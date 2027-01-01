//! Windows filesystem & object security (PRD #163 M4 — the release-gating
//! milestone that replaces #42's justified no-ops with real enforcement).
//!
//! The uniform Unix mode-bit model (`umask` + `0o700`/`0o600` + a `stat`-based
//! owner/mode trust check) maps onto three Win32 mechanisms, all built here so
//! the policy lives in one auditable file:
//!
//! | Unix | Windows |
//! |---|---|
//! | socket inode at `0o600` (umask-before-`bind`) | a **pipe security descriptor** with an explicit owner (`O:`) and a protected current-user-only DACL, applied to *every* pipe instance at creation ([`pipe_security_descriptor`]) |
//! | `verify_socket_trusted`: `stat` says uid == ours, mode == `0o600` | **server-SID verification** on the connected pipe handle ([`verify_pipe_server_is_current_user`]), run by both client entry points before a single byte is written |
//! | `0o700` dirs, `0o600` files | a protected current-user-only **DACL** on the directory / on the open file handle ([`set_file_owner_only`], [`ensure_owner_only_dir`]) |
//!
//! ### Why the DACL is built from SDDL
//!
//! `D:P(A;;<rights>;;;<sid>)` is a *protected* DACL (`P` blocks inheritance from
//! the parent container) holding exactly one allow-ACE, for exactly one SID. That
//! is the closest thing Win32 has to "0o600, and nothing the parent directory says
//! can loosen it" — the property a `DOT_AGENT_DECK_STATE_DIR` /
//! `DOT_AGENT_DECK_REMOTES` / `DOT_AGENT_DECK_SCHEDULES` override into a
//! world-writable directory would otherwise destroy. Hand-assembling an `ACL`
//! buffer would be the same bytes with more `unsafe`; the SDDL parser is in
//! `advapi32` and is the documented way to spell this.
//!
//! ### Everything fails closed
//!
//! Every function here returns an error rather than degrading to the default
//! (`Everyone`-readable) security descriptor: a silent fallback is exactly the
//! hole #42 left open. The SID comes from
//! [`crate::platform::paths::current_user_sid`] — the same cached token-derived
//! value the pipe *names* and the spawn mutex are namespaced by, so an object's
//! name and its ACL can never disagree about which user owns it.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_NONE_MAPPED, ERROR_SUCCESS, GENERIC_READ,
    GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::NetworkManagement::NetManagement::{
    NetApiBufferFree, NetGetJoinInformation, NetSetupUnjoined, NetSetupWorkgroupName,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    ConvertStringSidToSidW, GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT, SE_KERNEL_OBJECT,
    SE_OBJECT_TYPE, SetNamedSecurityInfoW, SetSecurityInfo,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
    DACL_SECURITY_INFORMATION, GetAce, GetAclInformation, GetSecurityDescriptorControl,
    GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, GetSidSubAuthority,
    GetSidSubAuthorityCount, GetTokenInformation, LookupAccountSidW, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
    SECURITY_ATTRIBUTES, TOKEN_MANDATORY_LABEL, TokenIntegrityLevel,
};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW,
    GetVolumeInformationByHandleW, READ_CONTROL, WRITE_DAC,
};

use super::codex_sandbox::SandboxIds;
use super::foreign_writer::{
    ACE_ALLOWED_CALLBACK, AclEntry, Foreign, Role, Security, foreign_writer, foreign_writer_except,
    is_administrators, is_trusted,
};

/// Security-descriptor string for a **named pipe** instance: we are the owner and
/// the only principal in a protected DACL.
///
/// - `O:{sid}` pins the object owner instead of leaving it to the token default.
///   That is what makes [`verify_pipe_server_is_current_user`] a reliable check:
///   the client compares the pipe's owner SID against its own, and Windows only
///   lets a process set an object's owner to a SID it already holds (an arbitrary
///   owner needs `SeRestorePrivilege`), so a foreign local user *cannot* forge a
///   pipe that looks like ours.
/// - `D:P` — protected DACL, no inherited ACEs.
/// - `(A;;GA;;;{sid})` — one allow-ACE granting `GENERIC_ALL`, which the file
///   generic mapping expands to `FILE_ALL_ACCESS`. That deliberately includes
///   `FILE_CREATE_PIPE_INSTANCE`, the right the daemon needs to create the *next*
///   instance on every accept.
///
/// No `Everyone`/`Users`/`SYSTEM` ACE: the Unix socket this replaces was `0o600`,
/// and the residual (a `SYSTEM`-level actor can take ownership) is the same
/// residual `root` has on Unix.
fn pipe_sddl(sid: &str) -> String {
    format!("O:{sid}D:P(A;;GA;;;{sid})")
}

/// [`pipe_sddl`] for a deck that runs `elevated`, which an agent's job gets too
/// (`platform::proc::windows::agent_job`): with a high integrity label,
/// which keeps the same user's programs that are not elevated from reading or
/// writing the pipe. The DACL cannot: an elevated and an ordinary program of
/// one user have the same SID, and the attach pipe starts commands for whoever
/// may connect to it.
pub(crate) fn own_sddl(sid: &str, elevated: bool) -> String {
    let mut sddl = pipe_sddl(sid);
    if elevated {
        sddl.push_str("S:(ML;;NWNRNX;;;HI)");
    }
    sddl
}

/// The integrity level of an elevated process, `SECURITY_MANDATORY_HIGH_RID`.
const HIGH_INTEGRITY: u32 = 0x3000;

/// Whether this process runs as administrator: its integrity level is high or
/// above. Resolved once, as a process keeps its token; a level that cannot be
/// read is an error, which keeps a daemon from opening its pipes without the
/// label it may need.
pub(crate) fn runs_elevated() -> io::Result<bool> {
    static ELEVATED: std::sync::OnceLock<Result<bool, String>> = std::sync::OnceLock::new();
    ELEVATED
        .get_or_init(|| {
            integrity_level(PROCESS_TOKEN)
                .map(|level| level >= HIGH_INTEGRITY)
                .map_err(|err| format!("cannot read this process's integrity level: {err}"))
        })
        .clone()
        .map_err(io::Error::other)
}

/// `GetCurrentProcessToken()`, a macro in the SDK: a handle that stands for this
/// process's token, needs no release and is not subject to an access check, so
/// it also answers on a thread that impersonates another account.
const PROCESS_TOKEN: HANDLE = -4isize as HANDLE;

/// `GetCurrentThreadEffectiveToken()`, another: the token of the account this
/// thread acts for, which is the process's unless it impersonates one.
const EFFECTIVE_TOKEN: HANDLE = -6isize as HANDLE;

/// The integrity level in `token`, the last part of its label's SID.
fn integrity_level(token: HANDLE) -> io::Result<u32> {
    // A label is a fixed part and a SID of one sub-authority; `u64` keeps the
    // structure aligned.
    let mut buf = [0u64; 16];
    let mut needed = 0u32;
    // SAFETY: `buf` is writable for the length given, and `needed` is a valid
    // out-pointer.
    if unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            buf.as_mut_ptr().cast(),
            std::mem::size_of_val(&buf) as u32,
            &mut needed,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: on success `buf` holds a `TOKEN_MANDATORY_LABEL` whose SID points
    // into `buf`; a valid SID's sub-authority count and the last sub-authority
    // are readable.
    unsafe {
        let sid = (*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let count = *GetSidSubAuthorityCount(sid);
        if count == 0 {
            return Err(io::Error::other("the integrity label names no level"));
        }
        Ok(*GetSidSubAuthority(sid, u32::from(count) - 1))
    }
}

/// Security-descriptor string for a **file** DACL; [`dir_sddl`] is a
/// directory's. Only the `D:`
/// clause is used — [`SetSecurityInfo`] / [`SetNamedSecurityInfoW`] are called
/// with `DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION`, so the
/// owner stays whatever the creating token made it and only the DACL is replaced.
///
/// `FA` (`FILE_ALL_ACCESS`) rather than `GA`: these are real file-system objects,
/// so the concrete file rights are what the ACL editor and `icacls` will show, and
/// what an inherited-ACE diff is readable against.
fn file_sddl(sid: &str) -> String {
    format!("D:P(A;;FA;;;{sid})")
}

/// Security-descriptor string for a **directory** DACL: [`file_sddl`]'s one
/// entry, which the files and folders in it inherit (`OICI`).
///
/// Without the inheritance, putting this DACL on a folder took the entries its
/// files had inherited away and gave them nothing instead, so nobody could
/// open them, the owner included: a second `daemon install` failed with
/// "Access is denied" on the logon task's copy (PRD #2828). Windows passes an
/// inherited entry on to what is already in the folder too, so locking a
/// folder again repairs the files an earlier version shut. The entry names the
/// owner alone, and a file with a protected DACL of its own takes none of it,
/// so this lets nobody else in.
fn dir_sddl(sid: &str) -> String {
    format!("D:P(A;OICI;FA;;;{sid})")
}

/// Create `dir` (recursively) **and unconditionally re-apply** a protected
/// current-user-only DACL — the counterpart of the Unix
/// `DirBuilder::mode(0o700)` + follow-up `set_permissions(0o700)`.
///
/// The unconditional re-apply is the whole point of this variant: a directory
/// left behind by a stale install (or created by hand under a permissive parent)
/// would otherwise keep an inherited `Users`-readable ACL. `%LOCALAPPDATA%` is
/// already per-user ACL'd, so in the default deployment this is defense in depth;
/// under a `DOT_AGENT_DECK_STATE_DIR` / `DOT_AGENT_DECK_LOCK_DIR` override into a
/// shared directory it is the only thing standing between the daemon log (which
/// carries hook payloads and agent task strings) and every local account.
pub fn ensure_owner_only_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    apply_owner_only_dacl_to_path(dir)
}

/// Create `dir` (recursively) with a protected current-user-only DACL, **without**
/// re-applying it to a pre-existing directory — the counterpart of the Unix
/// `DirBuilder::mode(0o700)`-only variant, which likewise leaves an existing
/// directory's mode alone so we never surprise-tighten a directory we did not
/// make (PRD #127 S2). Used by the `schedules.toml` atomic-write path.
///
/// "Did we create it?" is answered by probing first. `DirBuilder`'s mode has the
/// same shape of race on Unix (the kernel resolves it, we do it in user space), and
/// erring either way is benign: losing the probe means we skip a tightening we
/// would have been allowed to do, never that we loosen anything.
pub fn create_owner_only_dir(dir: &Path) -> io::Result<()> {
    let preexisting = dir.is_dir();
    std::fs::create_dir_all(dir)?;
    if preexisting {
        return Ok(());
    }
    apply_owner_only_dacl_to_path(dir)
}

/// Desired-access mask for a secret-bearing file the deck creates and then locks
/// down: what `std` would have asked for on its own (`GENERIC_WRITE`, from
/// `OpenOptions::write(true)`) **plus `WRITE_DAC`** — the right
/// [`set_file_owner_only`] needs to replace the file's DACL.
///
/// `WRITE_DAC` is not optional and cannot be acquired later. A Win32 access check
/// runs once, at `open`, and the granted mask is then frozen on the handle;
/// `SetSecurityInfo` re-checks nothing, it just tests the frozen mask and fails
/// `ERROR_ACCESS_DENIED` unless `DACL_SECURITY_INFORMATION` is backed by
/// `WRITE_DAC`. `GENERIC_WRITE` maps to `FILE_GENERIC_WRITE`, which contains
/// `READ_CONTROL` (via `STANDARD_RIGHTS_WRITE`) but *not* `WRITE_DAC` — so before
/// this existed, every owner-only file DACL write failed with error 5 on a real
/// Windows host while compiling and clippy-ing perfectly clean under
/// `cargo check --target x86_64-pc-windows-msvc` (PRD #163: only the
/// `windows-latest` `cargo nextest run` job executes this code).
///
/// Requesting `WRITE_DAC` is grantable wherever the deck legitimately writes:
/// Windows grants the *owner* of an object `READ_CONTROL | WRITE_DAC` implicitly,
/// and these files are always ones we just created. Where it is genuinely denied,
/// `open` now fails loudly instead of producing a handle that can only ever
/// half-secure the file — the fail-closed direction.
const OWNER_ONLY_WRITE_ACCESS: u32 = GENERIC_WRITE | WRITE_DAC;

/// Ask for the access rights the owner-only DACL write needs, since
/// `std::fs::OpenOptions` has no hook for a `SECURITY_ATTRIBUTES` and therefore no
/// Windows analogue of Unix's `OpenOptionsExt::mode(0o600)` — the DACL cannot be
/// supplied *at* create time, only immediately after.
///
/// So this is the create-time half of the Windows owner-only guarantee, in the
/// only form Win32 offers through `std`: [`OWNER_ONLY_WRITE_ACCESS`] on the
/// handle, which is what makes the [`set_file_owner_only`] call every caller runs
/// **before the first content byte** succeed. A secret-bearing
/// `remotes.toml`/`schedules.toml`/`session.toml` temp file is therefore exposed
/// under a loosened inherited ACL only while it is empty.
///
/// **Precondition:** the caller opens write-only (`OpenOptions::write(true)`,
/// with `create`/`create_new`/`truncate` as needed).
/// `OpenOptionsExt::access_mode` *overrides* the mask std derives from
/// `read`/`write`/`append`, so a future caller that also wants to read through
/// the same handle must widen [`OWNER_ONLY_WRITE_ACCESS`] rather than set
/// `.read(true)` and expect it to be honoured. Every current caller — the three
/// atomic config writers — is write-only.
pub fn set_create_mode_owner_only(opts: &mut std::fs::OpenOptions) {
    use std::os::windows::fs::OpenOptionsExt;

    opts.access_mode(OWNER_ONLY_WRITE_ACCESS);
}

/// [`OWNER_ONLY_WRITE_ACCESS`] plus `GENERIC_READ`, for the one caller that has to
/// read a file through the same handle it then rewrites (issue #331).
const OWNER_ONLY_READ_WRITE_ACCESS: u32 = OWNER_ONLY_WRITE_ACCESS | GENERIC_READ;

/// [`set_create_mode_owner_only`] for a caller that also READS through the
/// handle — the widening that function's precondition prescribes, since
/// `access_mode` overrides `.read(true)`.
///
/// Issue #331: `orchestrator_context::replace_coordination_file_if` reads a
/// work-done summary to decide whether it may replace it, then rewrites it on
/// the same handle. Under the write-only mask that read fails with
/// `ERROR_ACCESS_DENIED`, which surfaced on the `build-windows` job as every
/// second summary write failing.
pub fn set_create_mode_owner_only_readable(opts: &mut std::fs::OpenOptions) {
    use std::os::windows::fs::OpenOptionsExt;

    opts.access_mode(OWNER_ONLY_READ_WRITE_ACCESS);
}

/// Apply a protected current-user-only DACL to an already-open file — the
/// counterpart of the Unix `fchmod(0o600)` re-assert, and the place the Windows
/// owner-only property is actually established (its create-time half is only the
/// `WRITE_DAC` request in [`set_create_mode_owner_only`]).
///
/// Handle-based [`SetSecurityInfo`] rather than the path-based
/// [`SetNamedSecurityInfoW`]: the handle is anchored to the file we just opened, so
/// there is no second name resolution for an attacker to redirect between the
/// `open` and the ACL write.
///
/// Consequently `file` MUST have been opened through
/// [`set_create_mode_owner_only`] — a handle without `WRITE_DAC` in its frozen
/// granted mask can never satisfy this call, and gets a hard
/// `PermissionDenied` naming the cause rather than a silently unprotected file.
pub fn set_file_owner_only(file: &std::fs::File) -> io::Result<()> {
    let dacl = owner_only_dacl(&file_sddl(&current_user_sid()?))?;
    let handle = file.as_raw_handle() as HANDLE;
    // SAFETY: `handle` is the live handle owned by `file` for the duration of this
    // call. `dacl.acl` points into `dacl`'s still-owned security descriptor. The
    // two null SID arguments are the documented "do not change the owner/group"
    // form, consistent with the `*_SECURITY_INFORMATION` flags naming only the
    // DACL. `SetSecurityInfo` copies what it needs and retains no argument.
    let rc = unsafe {
        SetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl.acl,
            ptr::null(),
        )
    };
    win32_error_to_result(rc, "SetSecurityInfo (owner-only file DACL)").map_err(|err| {
        if rc == ERROR_ACCESS_DENIED {
            // The one failure mode worth naming: it is not about the file's
            // permissions but about the handle's, and it is invisible to
            // `cargo check --target`.
            return io::Error::new(
                err.kind(),
                format!(
                    "{err} — the handle lacks WRITE_DAC; open the file through \
                     set_create_mode_owner_only"
                ),
            );
        }
        err
    })
}

/// No-op: a named pipe has no inode mode to restate after the fact. The
/// owner-only property is established *at creation* by the security descriptor
/// [`pipe_security_descriptor`] hands `CreateNamedPipeW`, which is strictly
/// stronger than the Unix post-bind `0o600` restate this mirrors — there is no
/// moment at which the object exists with a weaker DACL.
///
/// Justified no-op (PRD #163 Edge Cases).
pub fn set_endpoint_mode_owner_only(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Out-of-band trust check for a daemon endpoint, mirroring the Unix
/// "`stat` says: a socket, owned by our uid, at mode `0o600`".
///
/// A `\\.\pipe\…` name has nothing to `stat`, so the Windows analogue is to open
/// it as a client and ask the kernel who owns the pipe object. That is exactly
/// what [`crate::platform::ipc::IpcClient::connect`] does before it returns, so
/// this is a connect-and-drop.
///
/// **The production trust boundary is not here.** On Unix this check is
/// out-of-band and the connect that follows is unguarded, so `daemon_attach` has
/// to call it. On Windows verification is welded into *both* client entry points
/// ([`crate::platform::ipc::IpcStream::connect`] and `IpcClient::connect`), so
/// every connection is verified whether or not anyone calls this — fail-closed by
/// construction rather than by remembering. This exists so the seam keeps its
/// meaning on both platforms and any future out-of-band caller gets a real answer
/// instead of `Ok(())`.
pub fn verify_endpoint_trusted(path: &Path) -> Result<(), String> {
    match crate::platform::ipc::IpcClient::connect(path) {
        Ok(_verified_and_dropped) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => Err(err.to_string()),
        Err(err) => Err(format!("cannot open the named pipe: {err}")),
    }
}

// ---------------------------------------------------------------------------
// Pipe security descriptor + server-SID verification (the #163 [BLOCKER])
// ---------------------------------------------------------------------------

/// Build the security descriptor every pipe instance is created with: owner =
/// the current user, protected DACL granting the current user and nobody else,
/// and for an elevated deck the label of [`own_sddl`].
///
/// Returned as an owning handle because `CreateNamedPipeW` reads the descriptor
/// *during* the call — the caller must keep this alive across it (see
/// [`OwnedSecurityDescriptor::security_attributes`]).
///
/// Fails closed: an unreadable SID or an unparsable SDDL string is an error, never
/// a fallback to the default descriptor (whose DACL grants `Everyone` read access
/// — the pipe-squat hole this closes).
pub fn pipe_security_descriptor() -> io::Result<OwnedSecurityDescriptor> {
    // Nobody can give an object a higher level than their own, so it is the
    // level of whoever makes the pipe that counts.
    let elevated = integrity_level(EFFECTIVE_TOKEN)? >= HIGH_INTEGRITY;
    security_descriptor_from_sddl(&own_sddl(&current_user_sid()?, elevated))
}

/// Verify that the kernel object behind `handle` was created by the current user,
/// by comparing the **object's owner SID** with ours.
///
/// Two callers, both security-critical:
///
/// 1. **The [BLOCKER]'s client half.** Both named-pipe client entry points
///    ([`crate::platform::ipc::IpcStream::connect`] and `IpcClient::connect`) run
///    this on the connected pipe handle **before the first byte is written**, so
///    the direct analogue of Unix's `metadata.uid() != our_uid` check on the
///    socket inode holds on Windows too. A foreign local user who wins the race to
///    `\\.\pipe\dot-agent-deck-<our-sid>-hook` gets a pipe owned by *their* SID,
///    and this refuses it before we leak hook payloads into it or accept a forged
///    reply from it.
/// 2. **The spawn mutex.** [`crate::platform::lock`] runs this when
///    `CreateMutexW` reports the object already existed, which detects a
///    pre-squatted `Global\dot-agent-deck-spawn-…` — the residual PRD #163 M2 left
///    for this milestone. The DACL we install protects an object *we* create; only
///    the owner check catches one we merely opened.
///
/// Sound because Windows will not let a process set an object owner to a SID its
/// token does not hold (an arbitrary owner needs `SeRestorePrivilege`), and because
/// both object kinds are created here with an explicit `O:<our-sid>` clause rather
/// than relying on the token's default owner.
pub fn verify_object_owner_is_current_user(handle: HANDLE) -> Result<(), String> {
    let owner =
        object_owner_sid(handle).map_err(|err| format!("cannot read the owner SID: {err}"))?;
    let ours =
        current_user_sid().map_err(|err| format!("cannot read the current user's SID: {err}"))?;
    super::endpoint_owner_is_trusted(&owner, &ours)
}

/// Verify that the **file** behind `handle` is one this process could have
/// created with a default security descriptor: its owner SID is our user SID
/// or our token's default owner SID ([`super::file_owner_is_trusted`] has the
/// rule and why it is sound).
///
/// [`verify_object_owner_is_current_user`] is the wrong check for such a file:
/// it relies on the object having been created with an explicit `O:<our-sid>`,
/// and a file written without one is owned by `BUILTIN\Administrators` under an
/// elevated administrator token, so our own file would be refused. The handle
/// needs `READ_CONTROL`, which a file opened for reading holds (`GENERIC_READ`
/// includes it).
pub fn verify_file_owner_is_current_user(handle: HANDLE) -> Result<(), String> {
    let owner = object_owner_sid_of(handle, SE_FILE_OBJECT)
        .map_err(|err| format!("cannot read the owner SID: {err}"))?;
    let ours =
        current_user_sid().map_err(|err| format!("cannot read the current user's SID: {err}"))?;
    let default_owner = crate::platform::paths::token_default_owner_sid()
        .map_err(|err| format!("cannot read the token's default owner SID: {err}"))?;
    super::file_owner_is_trusted(&owner, &ours, &default_owner).or_else(|reason| {
        // Git Bash, which runs Claude Code's hooks, makes the user the default
        // owner in the token of what it starts. An elevated deck's files still
        // belong to the Administrators group, which this process is in too.
        if is_administrators(&owner) && runs_elevated().unwrap_or(false) {
            Ok(())
        } else {
            Err(reason)
        }
    })
}

/// Verify that the file or folder behind `handle` belongs to this user, or to
/// the system or the computer's administrators ([`is_trusted`]), who can change
/// any file on it anyway.
///
/// Wider than [`verify_file_owner_is_current_user`], for a file another program
/// of this user's wrote: one that ran elevated leaves files the Administrators
/// group owns, and a daemon that is not elevated has to accept them. The handle
/// needs `READ_CONTROL`, which a file opened for reading holds.
pub(crate) fn verify_owner_is_user_or_administrators(handle: HANDLE) -> Result<(), String> {
    let owner = object_owner_sid_of(handle, SE_FILE_OBJECT)
        .map_err(|err| format!("cannot read the owner SID: {err}"))?;
    let ours =
        current_user_sid().map_err(|err| format!("cannot read the current user's SID: {err}"))?;
    if is_trusted(&owner, &ours) {
        Ok(())
    } else {
        Err(format!("owned by {owner}, another user"))
    }
}

/// The integrity label of the kernel object behind `handle`, as Windows writes
/// it, or `None` for one without a label.
#[cfg(test)]
pub(crate) fn object_label(handle: HANDLE) -> io::Result<Option<String>> {
    use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
    use windows_sys::Win32::Security::LABEL_SECURITY_INFORMATION;

    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `handle` is live for the call, `sd` is a stack local, and the nulls
    // are the documented "do not report this component" form.
    let rc = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            LABEL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut sd,
        )
    };
    win32_error_to_result(rc, "GetSecurityInfo (label)")?;
    let mut text: *mut u16 = ptr::null_mut();
    // SAFETY: `sd` is the descriptor the call above allocated; the text is
    // NUL-terminated, and both are freed once after they were read.
    let label = unsafe {
        let written = ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            1,
            LABEL_SECURITY_INFORMATION,
            &mut text,
            ptr::null_mut(),
        );
        let error = io::Error::last_os_error();
        LocalFree(sd as _);
        if written == 0 {
            return Err(error);
        }
        let len = (0..).take_while(|&at| *text.add(at) != 0).count();
        let label = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text as _);
        label
    };
    Ok(label.contains("(ML;").then_some(label))
}

/// Owner SID of the kernel object behind `handle`, in canonical string form.
///
/// `SE_KERNEL_OBJECT` (not `SE_FILE_OBJECT`): both callers hold kernel objects (a
/// named-pipe instance, a named mutex). The object type only selects the
/// generic-rights mapping, which is irrelevant when asking for
/// `OWNER_SECURITY_INFORMATION` alone — but it is the honest label.
///
/// Reading the owner needs `READ_CONTROL`, which every caller holds:
/// `GENERIC_READ` expands to `STANDARD_RIGHTS_READ | …`, `STANDARD_RIGHTS_READ`
/// *is* `READ_CONTROL`, and `MUTEX_ALL_ACCESS` includes it too.
pub(crate) fn object_owner_sid(handle: HANDLE) -> io::Result<String> {
    object_owner_sid_of(handle, SE_KERNEL_OBJECT)
}

/// [`object_owner_sid`] for an object of type `object_type` — `SE_FILE_OBJECT`
/// for a file handle.
fn object_owner_sid_of(handle: HANDLE, object_type: SE_OBJECT_TYPE) -> io::Result<String> {
    let mut owner: PSID = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `handle` is a live pipe handle owned by the caller for this call.
    // `owner`/`sd` are valid out-pointers; the nulls are the documented "do not
    // report this component" form. On success the callee `LocalAlloc`s one
    // descriptor (freed by the guard below) with `owner` pointing *into* it, so
    // the SID must be read while the guard is alive.
    let rc = unsafe {
        GetSecurityInfo(
            handle,
            object_type,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut sd,
        )
    };
    win32_error_to_result(rc, "GetSecurityInfo (object owner SID)")?;
    let _sd = OwnedSecurityDescriptor(sd);

    if owner.is_null() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the object has no owner SID",
        ));
    }
    sid_to_string(owner)
}

// ---------------------------------------------------------------------------
// Receipt-spool directories (PRD #1666 §3)
// ---------------------------------------------------------------------------

/// Create the directory `path` with a protected current-user-only DACL in the
/// same `CreateDirectoryW` call, so it never exists under an inherited ACL and
/// a concurrent opener never sees it half-secured. `Ok(false)` when it already
/// exists: an existing directory is left as it is, to be verified, never
/// repaired.
pub(crate) fn create_dir_owner_only(path: &Path) -> io::Result<bool> {
    let sd = security_descriptor_from_sddl(&dir_sddl(&current_user_sid()?))?;
    let attrs = sd.security_attributes();
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` is a NUL-terminated UTF-16 path and `attrs` points at
    // `sd`'s descriptor; both outlive the call, which copies the descriptor
    // into the new directory and retains neither.
    if unsafe { CreateDirectoryW(wide.as_ptr(), &attrs) } != 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) {
        return Ok(false);
    }
    Err(err)
}

/// Create the file `path` with a protected current-user-only DACL in the same
/// call, so it never exists under an inherited one. Refused with
/// `AlreadyExists` when anything is there, a link included, which is not
/// followed. The handle can be written, and what it wrote can be read by others
/// this user starts.
pub(crate) fn create_file_owner_only(path: &Path) -> io::Result<std::fs::File> {
    use std::os::windows::io::FromRawHandle as _;

    let sd = security_descriptor_from_sddl(&file_sddl(&current_user_sid()?))?;
    let attrs = sd.security_attributes();
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `wide` is a NUL-terminated path and `attrs` points at `sd`'s
    // descriptor; both outlive the call, which retains neither.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_WRITE | READ_CONTROL,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            &attrs,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call above just made this handle, and nothing else owns it.
    Ok(unsafe { std::fs::File::from_raw_handle(handle) })
}

/// Why an account that is not trusted ([`is_trusted`]) could change the folder
/// `dir` holds open or what is in it, or `None` when none could.
pub(crate) fn others_can_change(dir: &std::fs::File) -> Option<String> {
    let judged = current_user_sid().and_then(|ours| {
        let security = file_security(dir.as_raw_handle() as HANDLE)?;
        Ok(foreign_writer(&security, Role::Holder, &ours))
    });
    match judged {
        Ok(foreign) => foreign.map(|foreign| foreign.describe("it", account_label)),
        Err(e) => Some(format!("its permissions cannot be read ({e})")),
    }
}

/// Whether `file` is a regular file of this user's that no account which is not
/// trusted ([`is_trusted`]) can write.
pub(crate) fn only_this_user_writes(file: &std::fs::File) -> bool {
    let handle = file.as_raw_handle() as HANDLE;
    file.metadata().is_ok_and(|meta| meta.is_file())
        && verify_file_owner_is_current_user(handle).is_ok()
        && current_user_sid()
            .and_then(|ours| Ok(foreign_writer(&file_security(handle)?, Role::File, &ours)))
            .is_ok_and(|foreign| foreign.is_none())
}

/// Why an account other than this one could read or change `file`, or `None`
/// when none could. Administrators can give themselves the right to, as root
/// can on Unix.
pub(crate) fn others_can_open(file: &std::fs::File) -> Option<String> {
    let handle = file.as_raw_handle() as HANDLE;
    verify_file_owner_is_current_user(handle)
        .and_then(|()| verify_dacl_owner_only(handle))
        .err()
}

/// Take from every account that is not trusted ([`is_trusted`]) the right to
/// change the folder `dir` holds open and what is in it, and leave them what
/// else they may do, such as reading it: `chmod go-w`. A folder nobody else may
/// change stays as it is. An error says why others can still change it: one of
/// another account is not repaired, since its owner can take any right back.
pub(crate) fn keep_others_from_changing(dir: &std::fs::File) -> Result<(), String> {
    let ours =
        current_user_sid().map_err(|e| format!("the current user's SID cannot be read ({e})"))?;
    let judge = |dir: &std::fs::File| {
        let security = file_security(dir.as_raw_handle() as HANDLE)
            .map_err(|e| format!("its permissions cannot be read ({e})"))?;
        Ok::<_, String>(foreign_writer(&security, Role::Holder, &ours))
    };
    let refused = |foreign: Foreign| foreign.describe("it", account_label);
    match judge(dir)? {
        None => return Ok(()),
        Some(foreign @ (Foreign::Owner(_) | Foreign::UnknownAce(_))) => {
            return Err(refused(foreign));
        }
        Some(Foreign::Writer(_) | Foreign::NoDacl) => {}
    }
    let repair = || {
        let path = crate::platform::held_dir::final_path(dir)?;
        let writable = open_itself(&path, WRITE_DAC)?;
        let identity = crate::platform::held_dir::file_identity;
        if identity(dir).is_none() || identity(&writable) != identity(dir) {
            return Err(io::Error::other("it was replaced"));
        }
        take_rights_to_change(&writable, &ours)
    };
    repair().map_err(|e| format!("its permissions cannot be changed ({e})"))?;
    match judge(dir)? {
        None => Ok(()),
        Some(foreign) => Err(refused(foreign)),
    }
}

/// Store `file`'s own DACL on it again without the rights by which an account
/// that is not trusted could change it, and cut off from what the folder above
/// would hand down.
fn take_rights_to_change(file: &std::fs::File, ours: &str) -> io::Result<()> {
    let handle = file.as_raw_handle() as HANDLE;
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: as in `read_dacl`.
    let rc = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    win32_error_to_result(rc, "GetSecurityInfo (the folder's DACL)")?;
    let _sd = OwnedSecurityDescriptor(sd);
    if dacl.is_null() {
        // Everyone may do everything, and there is no entry to change.
        let own = owner_only_dacl(&dir_sddl(ours))?;
        return store_protected_dacl(handle, own.acl);
    }
    // SAFETY: `dacl` points into the descriptor `_sd` keeps alive.
    let entries = unsafe { acl_entries(dacl) }?.unwrap_or_default();
    for (index, entry) in (0u32..).zip(&entries) {
        let mut ace: *mut core::ffi::c_void = ptr::null_mut();
        // SAFETY: an index below the count, and a valid out-pointer.
        if unsafe { GetAce(dacl, index, &mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the entry lies in the descriptor's own memory, which is ours
        // to write until it is freed, and starts with a header; the kinds whose
        // mask is written share `ACCESS_ALLOWED_ACE`'s layout.
        unsafe {
            (*ace.cast::<ACE_HEADER>()).AceFlags &= !INHERITED_ACE;
            if let Some(mask) = entry.without_rights_to_change(ours) {
                (*ace.cast::<ACCESS_ALLOWED_ACE>()).Mask = mask;
            }
        }
    }
    store_protected_dacl(handle, dacl)
}

/// `INHERITED_ACE`: the entry came from the folder above. One that stays when
/// that folder no longer hands anything down is the object's own.
const INHERITED_ACE: u8 = 0x10;

/// Store `dacl`, protected, on the file or folder behind `handle`, which needs
/// `WRITE_DAC`.
fn store_protected_dacl(handle: HANDLE, dacl: *const ACL) -> io::Result<()> {
    // SAFETY: the caller's handle and DACL are live for the call, which copies
    // what it needs; the nulls mean "leave the owner and the group".
    let rc = unsafe {
        SetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl,
            ptr::null(),
        )
    };
    win32_error_to_result(rc, "SetSecurityInfo (the folder's DACL)")
}

/// The DACL stored on the object behind `handle`, as data. The handle needs
/// `READ_CONTROL`, which `GENERIC_READ` includes.
pub(crate) fn read_dacl(handle: HANDLE) -> io::Result<super::DaclSummary> {
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `handle` is live for the call; `dacl`/`sd` are valid
    // out-pointers and the nulls are the documented "do not report this
    // component" form. One `LocalAlloc`'d descriptor comes back, freed by the
    // guard below, and `dacl` points into it.
    let rc = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    win32_error_to_result(rc, "GetSecurityInfo (stored DACL)")?;
    let sd = OwnedSecurityDescriptor(sd);
    let mut control: u16 = 0;
    let mut revision: u32 = 0;
    // SAFETY: `sd.0` is the live descriptor the guard owns; the out-pointers
    // are stack locals.
    if unsafe { GetSecurityDescriptorControl(sd.0, &mut control, &mut revision) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let protected = control & SE_DACL_PROTECTED != 0;
    // SAFETY: `dacl` is null or points into the descriptor `sd` keeps alive.
    let entries = unsafe { acl_entries(dacl) }?;
    Ok(super::DaclSummary {
        present: entries.is_some(),
        protected,
        aces: entries
            .unwrap_or_default()
            .into_iter()
            .map(|ace| super::AceSummary {
                kind: ace.kind,
                sid: ace.sid,
            })
            .collect(),
    })
}

/// The entries of `dacl`, or `None` for a null one.
///
/// # Safety
///
/// `dacl` must be null or point to a valid ACL that stays alive for the call.
unsafe fn acl_entries(dacl: *mut ACL) -> io::Result<Option<Vec<AclEntry>>> {
    if dacl.is_null() {
        return Ok(None);
    }
    let mut size = ACL_SIZE_INFORMATION::default();
    // SAFETY: `dacl` is valid per this function's contract, and `size` is a
    // correctly sized out-buffer for `AclSizeInformation`.
    if unsafe {
        GetAclInformation(
            dacl,
            (&mut size as *mut ACL_SIZE_INFORMATION).cast(),
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut entries = Vec::with_capacity(size.AceCount as usize);
    for index in 0..size.AceCount {
        let mut ace: *mut core::ffi::c_void = ptr::null_mut();
        // SAFETY: `index` is below the ACL's ACE count and `ace` is a valid
        // out-pointer; the ACE it receives lives inside `dacl`.
        if unsafe { GetAce(dacl, index, &mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: every ACE starts with an `ACE_HEADER`.
        let header = unsafe { *(ace as *const ACE_HEADER) };
        let kind = header.AceType;
        let (mask, sid) = if matches!(
            kind,
            super::ACE_ALLOWED | super::ACE_DENIED | ACE_ALLOWED_CALLBACK
        ) {
            // SAFETY: these types share `ACCESS_ALLOWED_ACE`'s layout, whose
            // SID begins at `SidStart` and lies within the ACE.
            let (mask, start) = unsafe {
                let ace = ace as *const ACCESS_ALLOWED_ACE;
                ((*ace).Mask, std::ptr::addr_of!((*ace).SidStart))
            };
            (mask, sid_to_string(start as PSID)?)
        } else {
            (0, String::new())
        };
        entries.push(AclEntry {
            kind,
            flags: header.AceFlags,
            mask,
            sid,
        });
    }
    Ok(Some(entries))
}

/// Refuse a directory whose stored DACL is anything but protected and
/// owner-only ([`super::dacl_is_owner_only`] has the rule).
pub(crate) fn verify_dacl_owner_only(handle: HANDLE) -> Result<(), String> {
    let dacl = read_dacl(handle).map_err(|err| format!("cannot read the DACL: {err}"))?;
    let ours =
        current_user_sid().map_err(|err| format!("cannot read the current user's SID: {err}"))?;
    super::dacl_is_owner_only(&dacl, &ours)
}

// ---------------------------------------------------------------------------
// Who else could change it (PRD #164)
// ---------------------------------------------------------------------------

/// The owner and the DACL of the file or directory behind `handle`, which
/// needs `READ_CONTROL`.
fn file_security(handle: HANDLE) -> io::Result<Security> {
    let mut owner: PSID = ptr::null_mut();
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `handle` is live for the call and the out-pointers are stack
    // locals; the nulls are the documented "do not report this component"
    // form. One `LocalAlloc`'d descriptor comes back, freed by the guard
    // below, and `owner` and `dacl` point into it.
    let rc = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    win32_error_to_result(rc, "GetSecurityInfo (owner and DACL)")?;
    let _sd = OwnedSecurityDescriptor(sd);
    Ok(Security {
        owner: if owner.is_null() {
            String::new()
        } else {
            sid_to_string(owner)?
        },
        // SAFETY: `dacl` is null or points into the descriptor `_sd` keeps
        // alive.
        dacl: unsafe { acl_entries(dacl) }?,
    })
}

/// The owner and the DACL `sddl` spells, which is how Task Scheduler reports a
/// task's.
fn sddl_security(sddl: &str) -> io::Result<Security> {
    let sd = security_descriptor_from_sddl(sddl)?;
    let mut owner: PSID = ptr::null_mut();
    let mut defaulted: i32 = 0;
    let mut present: i32 = 0;
    let mut dacl: *mut ACL = ptr::null_mut();
    // SAFETY: `sd.0` is the valid descriptor `sd` owns, and the out-pointers
    // are stack locals that outlive both calls; what they receive points into
    // the descriptor.
    if unsafe { GetSecurityDescriptorOwner(sd.0, &mut owner, &mut defaulted) } == 0
        || unsafe { GetSecurityDescriptorDacl(sd.0, &mut present, &mut dacl, &mut defaulted) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(Security {
        owner: if owner.is_null() {
            String::new()
        } else {
            sid_to_string(owner)?
        },
        dacl: if present == 0 {
            None
        } else {
            // SAFETY: `dacl` is null or points into the descriptor `sd` keeps
            // alive.
            unsafe { acl_entries(dacl) }?
        },
    })
}

/// Who besides the user could edit the Task Scheduler task whose security
/// descriptor is `sddl`, as a sentence, or `None`.
pub(crate) fn task_descriptor_untrusted_writer(sddl: &str) -> io::Result<Option<String>> {
    let ours = current_user_sid()?;
    Ok(foreign_writer(&sddl_security(sddl)?, Role::Task, &ours)
        .map(|foreign| foreign.describe("it", account_label)))
}

/// `sid` as a message names it: `DOMAIN\name (S-1-…)`, or the SID alone when
/// it resolves to no account.
fn account_label(sid: &str) -> String {
    if sid.is_empty() {
        return "an unknown account".to_string();
    }
    match account_name(sid) {
        Some(name) => format!("{name} ({sid})"),
        None => format!("the account {sid}"),
    }
}

fn account_name(sid: &str) -> Option<String> {
    look_up_account(sid).ok()
}

/// Whether Windows finds no account of the SID `sid`. In a domain that is no
/// proof there is none: Windows gives the same answer when the domain does not
/// reply in time. [`knows_every_account`] says where it is one.
fn names_no_account(sid: &str) -> bool {
    look_up_account(sid).is_err_and(|e| e.raw_os_error() == Some(ERROR_NONE_MAPPED as i32))
}

/// Whether this computer is in no domain, so that the accounts it can give
/// rights to are its own and it needs to ask no other computer about them.
/// `false` when Windows does not say.
pub(crate) fn knows_every_account() -> bool {
    let mut name: *mut u16 = ptr::null_mut();
    let mut status = 0;
    // SAFETY: a null server is this computer, and the out-pointers are stack
    // locals that outlive the call.
    let rc = unsafe { NetGetJoinInformation(ptr::null(), &mut name, &mut status) };
    if !name.is_null() {
        // SAFETY: the buffer the call above allocated, not used again.
        unsafe { NetApiBufferFree(name.cast()) };
    }
    rc == 0 && [NetSetupUnjoined, NetSetupWorkgroupName].contains(&status)
}

fn look_up_account(sid: &str) -> io::Result<String> {
    let wide: Vec<u16> = sid.encode_utf16().chain(std::iter::once(0)).collect();
    let mut psid: PSID = ptr::null_mut();
    // SAFETY: `wide` is NUL-terminated and outlives the call; on success
    // `psid` receives a `LocalAlloc`'d SID, freed below.
    if unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut psid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut name = [0u16; 257];
    let mut domain = [0u16; 257];
    let (mut name_len, mut domain_len) = (name.len() as u32, domain.len() as u32);
    let mut kind = 0;
    // SAFETY: `psid` is the valid SID just converted; each buffer is passed
    // with its own length, and the out-values are stack locals.
    let found = unsafe {
        LookupAccountSidW(
            ptr::null(),
            psid,
            name.as_mut_ptr(),
            &mut name_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut kind,
        )
    } != 0;
    // Read before anything else can replace it.
    let error = (!found).then(io::Error::last_os_error);
    // SAFETY: frees exactly the SID allocated above, not used again.
    unsafe { LocalFree(psid.cast()) };
    if let Some(error) = error {
        return Err(error);
    }
    let text = |buffer: &[u16], len: u32| String::from_utf16_lossy(&buffer[..len as usize]);
    let (name, domain) = (text(&name, name_len), text(&domain, domain_len));
    Ok(if domain.is_empty() {
        name
    } else {
        format!("{domain}\\{name}")
    })
}

/// Open `path` itself, not what a link there points at, to read its owner,
/// permissions and attributes, plus `access`.
fn open_itself(path: &Path, access: u32) -> io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;

    std::fs::OpenOptions::new()
        .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES | access)
        // A directory opens only with backup semantics, which grant nothing
        // the caller does not have.
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

/// Make `opts` open a link itself rather than what it points at, the
/// counterpart of `O_NOFOLLOW`: the open succeeds, and the caller refuses the
/// link by what it then reads of it. A folder opens too, so that it can be
/// refused as one.
pub(crate) fn set_open_without_following(opts: &mut std::fs::OpenOptions) {
    use std::os::windows::fs::OpenOptionsExt;

    opts.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
}

/// Refuse the open `file`, opened through [`set_open_without_following`],
/// when it is a link or any other reparse point, or when someone besides the
/// user, SYSTEM, Administrators and TrustedInstaller owns it or could change
/// it. That others can read it is no reason to refuse it.
///
/// The counterpart of a Unix caller's `O_NOFOLLOW`, owner and write-bit
/// checks. An elevated run of the deck leaves files the Administrators group
/// owns, which is why that owner is accepted.
pub(crate) fn refuse_untrusted_file(file: &std::fs::File) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::AsRawHandle;

    let refused = |why: String| Err(io::Error::new(io::ErrorKind::InvalidData, why));
    if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return refused("it is a symlink or another reparse point".into());
    }
    let security = file_security(file.as_raw_handle() as HANDLE)?;
    match foreign_writer(&security, Role::File, &current_user_sid()?) {
        Some(foreign) => refused(foreign.describe("it", account_label)),
        None => Ok(()),
    }
}

/// `GetDriveTypeW`'s answer for a network drive.
const DRIVE_REMOTE: u32 = 4;
/// The volume flag for a file system that keeps permissions.
const FILE_PERSISTENT_ACLS: u32 = 8;

/// Why the permissions of files under `root` say nothing about who can change
/// them on this computer, or `None` for a local disk that keeps permissions.
///
/// On a share, SYSTEM and Administrators are the file server's own, so its
/// files can pass [`foreign_writer`] while that server's administrators change
/// them. A FAT or exFAT disk keeps no permissions at all.
fn not_a_judged_disk(root: &Path, opened: &std::fs::File) -> Option<String> {
    if is_on_network(root) {
        return Some(format!(
            "`{}` is on the network, where this computer does not decide who can change files",
            root.display()
        ));
    }
    match keeps_permissions(opened) {
        Ok(true) => None,
        Ok(false) => Some(format!(
            "the disk `{}` keeps no file permissions, so anyone who can use it can change files",
            root.display()
        )),
        Err(e) => Some(format!(
            "the file system of `{}` cannot be read ({e})",
            root.display()
        )),
    }
}

/// Whether `path`, an absolute one, is on another computer: a share, or a drive
/// connected to one.
pub(crate) fn is_on_network(path: &Path) -> bool {
    use std::path::{Component, PathBuf};

    if crate::platform::shell::is_network_path(path) {
        return true;
    }
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let root: PathBuf = [Component::Prefix(prefix), Component::RootDir]
        .into_iter()
        .collect();
    let wide: Vec<u16> = root.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `wide` is NUL-terminated and outlives the call.
    unsafe { GetDriveTypeW(wide.as_ptr()) == DRIVE_REMOTE }
}

/// Whether the disk the file or folder `opened` is on keeps permissions, as
/// NTFS does and FAT does not.
pub(crate) fn keeps_permissions(opened: &std::fs::File) -> io::Result<bool> {
    let mut flags = 0u32;
    // SAFETY: the handle is open for as long as `opened`, `flags` is a stack
    // local, and the nulls are the documented "do not report this" form.
    let read = unsafe {
        GetVolumeInformationByHandleW(
            opened.as_raw_handle() as HANDLE,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut flags,
            ptr::null_mut(),
            0,
        )
    } != 0;
    if !read {
        return Err(io::Error::last_os_error());
    }
    Ok(flags & FILE_PERSISTENT_ACLS != 0)
}

/// Why someone besides the user, SYSTEM, Administrators and TrustedInstaller
/// could change what running the program at `path` runs, or `None` when they
/// could not.
///
/// The Windows counterpart of the Unix `platform::paths::untrusted_writer`,
/// walked the same way: one component at a time from the drive, following
/// every symbolic link and junction, judging each directory, each link and the
/// file by its own owner and DACL ([`super::foreign_writer`] has the rights
/// each is judged on). What cannot be read is refused, and so is any step that
/// is not on a local disk with permissions of its own ([`not_a_judged_disk`]).
///
/// It describes the path at the time of the call: nothing holds it in place
/// afterwards.
pub(crate) fn untrusted_path_writer(path: &Path) -> Option<String> {
    untrusted_writer_on_the_way(path, false, None, knows_every_account)
}

/// [`untrusted_path_writer`] for a project: why someone who is not trusted
/// could change the folder `path` or what is in it, or put another one in its
/// place. The entry Codex's own sandbox made there, as recorded in the user's
/// `codex_home`, lets nobody in and is passed over (issue #3108,
/// [`super::codex_sandbox`]), on a computer that is in no domain.
pub(crate) fn untrusted_folder_writer(path: &Path, codex_home: Option<&Path>) -> Option<String> {
    untrusted_writer_on_the_way(path, true, codex_home, knows_every_account)
}

/// The identifiers the Codex whose home is `home` recorded for its sandbox, or
/// `None` when they cannot be read or another account could have written them. A
/// home on the network is not opened: it is not trusted, and may not answer.
fn codex_sandbox_ids(home: &Path) -> Option<SandboxIds> {
    use std::io::Read as _;

    const MAX_BYTES: u64 = 4 * 1024 * 1024;

    if is_on_network(home) {
        return None;
    }
    let path = home.join(super::codex_sandbox::FILE_NAME);
    let file = std::fs::File::open(&path).ok()?;
    // The file held open is judged and then read; the path says whether another
    // account could have put it there.
    let judged = current_user_sid().and_then(|ours| {
        let security = file_security(file.as_raw_handle() as HANDLE)?;
        Ok(foreign_writer(&security, Role::File, &ours))
    });
    let theirs = match judged {
        Ok(None) => untrusted_path_writer(&path),
        Ok(Some(foreign)) => Some(foreign.describe("it", account_label)),
        Err(e) => Some(format!("its permissions cannot be read ({e})")),
    };
    if let Some(why) = theirs {
        tracing::warn!(path = %path.display(), why, "Codex's record of its sandbox is not used");
        return None;
    }
    let mut text = String::new();
    file.take(MAX_BYTES).read_to_string(&mut text).ok()?;
    SandboxIds::parse(&text)
}

fn untrusted_writer_on_the_way(
    path: &Path,
    folder: bool,
    codex_home: Option<&Path>,
    knows_every_account: impl Fn() -> bool,
) -> Option<String> {
    use std::collections::VecDeque;
    use std::ffi::OsString;
    use std::path::{Component, PathBuf};

    const MAX_LINKS: usize = 40;

    /// `path`'s root (`C:\`, `\\server\share\`; empty for a relative one) and
    /// the names under it.
    fn split(path: &Path) -> (PathBuf, Vec<OsString>) {
        let mut root = PathBuf::new();
        let mut names = Vec::new();
        for component in path.components() {
            match component {
                Component::Prefix(_) | Component::RootDir => root.push(component),
                Component::CurDir => {}
                Component::ParentDir => names.push("..".into()),
                Component::Normal(name) => names.push(name.to_os_string()),
            }
        }
        (root, names)
    }

    let ours = match current_user_sid() {
        Ok(sid) => sid,
        Err(e) => return Some(format!("the current user's SID cannot be read ({e})")),
    };
    // Read only when an entry would keep the folder refused.
    let codex = std::cell::LazyCell::new(|| codex_home.and_then(codex_sandbox_ids));
    let judge = |entry: &Path, file: &std::fs::File, role: Role| {
        let what = format!("`{}`", entry.display());
        match file_security(file.as_raw_handle() as HANDLE) {
            Ok(security) => foreign_writer_except(&security, role, &ours, |ace| {
                codex
                    .as_ref()
                    .is_some_and(|codex| codex.made(ace, &entry.to_string_lossy(), &ours))
                    && knows_every_account()
                    && names_no_account(&ace.sid)
            })
            .map(|foreign| foreign.describe(&what, account_label)),
            Err(e) => Some(format!("the permissions of {what} cannot be read ({e})")),
        }
    };
    let unreadable =
        |entry: &Path, e: io::Error| Some(format!("`{}` cannot be read ({e})", entry.display()));

    if !path.is_absolute() {
        return Some(format!("`{}` is not an absolute path", path.display()));
    }
    let (mut root, names) = split(path);
    let mut current = root.clone();
    let mut pending: VecDeque<OsString> = names.into();
    let mut links = 0;
    while let Some(name) = pending.pop_front() {
        if name == ".." {
            // `current` holds no link, so its lexical parent is its real one.
            if current != root {
                current.pop();
            }
            continue;
        }
        let role = if pending.is_empty() && !folder {
            Role::Holder
        } else {
            Role::Ancestor
        };
        match open_itself(&current, 0) {
            Ok(dir) => {
                if current == root
                    && let Some(reason) = not_a_judged_disk(&root, &dir)
                {
                    return Some(reason);
                }
                if let Some(reason) = judge(&current, &dir, role) {
                    return Some(reason);
                }
            }
            Err(e) => return unreadable(&current, e),
        }
        let entry = current.join(&name);
        let opened = open_itself(&entry, 0).and_then(|file| Ok((file.metadata()?, file)));
        let (meta, file) = match opened {
            Ok(opened) => opened,
            Err(e) => return unreadable(&entry, e),
        };
        // True for a junction too: any reparse point that names another path.
        if meta.file_type().is_symlink() {
            if let Some(reason) = judge(&entry, &file, Role::Link) {
                return Some(reason);
            }
            links += 1;
            if links > MAX_LINKS {
                return Some(format!("`{}` goes through too many links", path.display()));
            }
            let target = match std::fs::read_link(&entry) {
                Ok(target) => target,
                Err(e) => return unreadable(&entry, e),
            };
            let (target_root, names) = split(&target);
            if target.is_absolute() {
                root = target_root;
                current = root.clone();
            } else if target.has_root() {
                current = root.clone();
            }
            for name in names.into_iter().rev() {
                pending.push_front(name);
            }
            continue;
        }
        if meta.is_dir() {
            current = entry;
            continue;
        }
        if !pending.is_empty() {
            return Some(format!("`{}` is not a directory", entry.display()));
        }
        return judge(&entry, &file, Role::File);
    }
    if !folder {
        return Some(format!("`{}` does not name a file", path.display()));
    }
    match open_itself(&current, 0) {
        Ok(dir) => not_a_judged_disk(&root, &dir).or_else(|| judge(&current, &dir, Role::Holder)),
        Err(e) => unreadable(&current, e),
    }
}

/// Make the existing directory `path` private to the user, refusing one that
/// is a link, is not a directory, or belongs to someone else.
///
/// A directory's owner can always rewrite its DACL, so making someone else's
/// private to us would last only until they changed it back. The owner is
/// accepted when it is us ([`verify_file_owner_is_current_user`]), or SYSTEM
/// or Administrators: an elevated run of ours leaves a directory the
/// Administrators group owns, and those two could change ours anyway.
///
/// All of it goes through one handle, opened without following a link, so the
/// directory checked is the one changed.
pub(crate) fn make_own_dir_private(path: &Path) -> Result<(), String> {
    let dir = open_itself(path, WRITE_DAC)
        .map_err(|e| format!("its permissions cannot be changed: {e}"))?;
    let meta = dir
        .metadata()
        .map_err(|e| format!("it cannot be read: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err("it is a link to another folder".to_string());
    }
    if !meta.is_dir() {
        return Err("it is not a directory".to_string());
    }
    let handle = dir.as_raw_handle() as HANDLE;
    if verify_file_owner_is_current_user(handle).is_err() {
        let owner = object_owner_sid_of(handle, SE_FILE_OBJECT)
            .map_err(|e| format!("its owner cannot be read: {e}"))?;
        let ours = current_user_sid()
            .map_err(|e| format!("the current user's SID cannot be read: {e}"))?;
        if !is_trusted(&owner, &ours) {
            return Err(format!("it belongs to {}", account_label(&owner)));
        }
    }
    set_file_owner_only(&dir).map_err(|e| format!("it cannot be made private: {e}"))
}

// ---------------------------------------------------------------------------
// Win32 plumbing
// ---------------------------------------------------------------------------

/// The current user's SID string, or an `io::Error` — never a panic and never a
/// fallback. See [`crate::platform::paths::current_user_sid`].
fn current_user_sid() -> io::Result<String> {
    crate::platform::paths::current_user_sid()
}

/// A `LocalAlloc`'d security descriptor, freed on drop. Used both for descriptors
/// we build from SDDL and for the one `GetSecurityInfo` hands back.
pub struct OwnedSecurityDescriptor(PSECURITY_DESCRIPTOR);

impl OwnedSecurityDescriptor {
    /// A `SECURITY_ATTRIBUTES` pointing at this descriptor, for
    /// `CreateNamedPipeW`. Borrowing `self` is what ties the struct's lifetime to
    /// the call: the descriptor must outlive it (the kernel copies the descriptor
    /// into the new object *during* creation, and reads nothing afterwards).
    ///
    /// `bInheritHandle: 0` — the daemon is spawned `DETACHED_PROCESS` with
    /// explicit stdio and nothing should inherit a listening pipe instance.
    pub fn security_attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        }
    }
}

impl Drop for OwnedSecurityDescriptor {
    fn drop(&mut self) {
        if self.0.is_null() {
            return;
        }
        // SAFETY: frees exactly the buffer `advapi32` `LocalAlloc`'d for us
        // (either from SDDL conversion or from `GetSecurityInfo`); `self.0` is
        // never read again.
        unsafe { LocalFree(self.0.cast()) };
    }
}

/// A DACL borrowed out of an owned security descriptor. The `acl` pointer is only
/// valid while `_sd` is alive, which the struct enforces by owning it.
struct OwnedDacl {
    _sd: OwnedSecurityDescriptor,
    acl: *mut ACL,
}

/// Parse `sddl` into a security descriptor.
pub(crate) fn security_descriptor_from_sddl(sddl: &str) -> io::Result<OwnedSecurityDescriptor> {
    let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `wide` is a NUL-terminated UTF-16 SDDL string that outlives the
    // call, `sd` is a valid out-pointer, and a null size pointer is the
    // documented "do not report the size" form. On success the callee hands back
    // a `LocalAlloc`'d descriptor, freed by `OwnedSecurityDescriptor::drop`.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            ptr::null_mut(),
        )
    } == 0
    {
        let err = io::Error::last_os_error();
        return Err(io::Error::new(
            err.kind(),
            format!("cannot build the owner-only security descriptor {sddl:?}: {err}"),
        ));
    }
    Ok(OwnedSecurityDescriptor(sd))
}

/// Parse `sddl` and extract its DACL, keeping the descriptor alive alongside it.
///
/// A descriptor whose DACL is *absent* (`daclpresent == 0`) or NULL would mean
/// "grant everyone everything" if we passed it to `SetSecurityInfo`, so both are
/// rejected — the fail-closed direction. Our own SDDL always carries a `D:`
/// clause, so this only fires if that literal is ever broken.
fn owner_only_dacl(sddl: &str) -> io::Result<OwnedDacl> {
    let sd = security_descriptor_from_sddl(sddl)?;
    let mut present: i32 = 0;
    let mut acl: *mut ACL = ptr::null_mut();
    let mut defaulted: i32 = 0;
    // SAFETY: `sd.0` is a valid descriptor owned by `sd`; the three out-pointers
    // are stack locals that outlive the call. On success `acl` points *into* the
    // descriptor, which `OwnedDacl` keeps alive.
    if unsafe { GetSecurityDescriptorDacl(sd.0, &mut present, &mut acl, &mut defaulted) } == 0 {
        let err = io::Error::last_os_error();
        return Err(io::Error::new(
            err.kind(),
            format!("cannot read the DACL out of {sddl:?}: {err}"),
        ));
    }
    if present == 0 || acl.is_null() {
        return Err(io::Error::other(format!(
            "{sddl:?} produced a NULL DACL (which would grant everyone access)"
        )));
    }
    Ok(OwnedDacl { _sd: sd, acl })
}

/// Apply a protected current-user-only DACL to the file or directory at `path`.
///
/// Path-based because directories are created through `std::fs` and we never hold
/// a handle to them. `SE_FILE_OBJECT` covers both files and directories.
fn apply_owner_only_dacl_to_path(path: &Path) -> io::Result<()> {
    apply_dacl_to_path(path, &owner_only_dacl(&dir_sddl(&current_user_sid()?))?)
}

/// Store `dacl`, protected, on the file or directory at `path`.
fn apply_dacl_to_path(path: &Path, dacl: &OwnedDacl) -> io::Result<()> {
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` is a NUL-terminated UTF-16 path that outlives the call,
    // `dacl.acl` points into a descriptor `dacl` still owns, and the two null SID
    // arguments are the documented "do not change the owner/group" form matching
    // the DACL-only `*_SECURITY_INFORMATION` flags.
    let rc = unsafe {
        SetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl.acl,
            ptr::null(),
        )
    };
    win32_error_to_result(
        rc,
        &format!(
            "SetNamedSecurityInfoW (owner-only DACL on {})",
            path.display()
        ),
    )
}

/// Canonical string form (`S-1-5-21-…`) of a SID.
///
/// The trust comparison is done on these strings rather than with `EqualSid`
/// because the conversion is a bijection — `ConvertSidToStringSidW` is the
/// canonical rendering, and both sides of the comparison come from it — and
/// because it makes the decision ([`super::endpoint_owner_is_trusted`]) pure data,
/// so the fail-closed rules are unit-testable on Linux CI as well as on Windows.
fn sid_to_string(sid: PSID) -> io::Result<String> {
    let mut wide: *mut u16 = ptr::null_mut();
    // SAFETY: `sid` is a valid SID owned by the caller's still-live descriptor and
    // `wide` is a valid out-pointer; on success the callee hands back a
    // `LocalAlloc`'d NUL-terminated string, freed below.
    if unsafe { ConvertSidToStringSidW(sid, &mut wide) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `wide` is the NUL-terminated `LocalAlloc`'d string the call just
    // handed back, and nothing else refers to it.
    Ok(unsafe { take_local_wide_string(wide) })
}

/// Copy a NUL-terminated UTF-16 string out of an `advapi32`-`LocalAlloc`'d buffer
/// and free the buffer.
///
/// # Safety
///
/// `wide` must be a non-null, NUL-terminated, `LocalAlloc`'d buffer that the
/// caller owns and does not read again.
unsafe fn take_local_wide_string(wide: *mut u16) -> String {
    let mut len = 0usize;
    // SAFETY: `wide` is NUL-terminated, so the scan stops inside the allocation.
    while unsafe { *wide.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `len` UTF-16 units of the live `LocalAlloc`'d buffer.
    let out = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(wide, len) });
    // SAFETY: frees exactly the buffer the caller passed ownership of; `wide` is
    // not read again.
    unsafe { LocalFree(wide.cast()) };
    out
}

/// Map a `WIN32_ERROR`-returning security API onto `io::Result`. These functions
/// return the error code directly instead of setting the thread's last error, so
/// `io::Error::last_os_error()` would report something unrelated.
fn win32_error_to_result(rc: u32, what: &str) -> io::Result<()> {
    if rc == ERROR_SUCCESS {
        return Ok(());
    }
    let err = io::Error::from_raw_os_error(rc as i32);
    Err(io::Error::new(err.kind(), format!("{what} failed: {err}")))
}

#[cfg(test)]
pub(crate) mod tests {
    use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;

    use super::*;

    // These run on the `windows-latest` CI job (`cargo nextest run`), where they
    // exercise the real advapi32 calls against real objects — the part a Linux
    // `cargo check --target` cannot reach. The pure-data half of the trust
    // decision is tested on every platform in `super::super::tests`.

    /// The [BLOCKER]'s server half: a real security descriptor is built, it names
    /// the current user as owner, and its DACL is present and non-NULL (a NULL
    /// DACL would grant everyone access — the failure mode this whole milestone
    /// exists to prevent).
    #[test]
    fn pipe_security_descriptor_is_owner_only_and_has_a_real_dacl() {
        let sid = current_user_sid().expect("read the current user SID");
        let sddl = pipe_sddl(&sid);
        assert!(sddl.starts_with(&format!("O:{sid}")), "{sddl}");
        assert!(sddl.contains("D:P("), "the DACL must be protected: {sddl}");
        assert_eq!(
            sddl.matches(&sid).count(),
            2,
            "owner and the single ACE must both be us: {sddl}"
        );

        let sd = pipe_security_descriptor().expect("build the pipe security descriptor");
        let attrs = sd.security_attributes();
        assert!(!attrs.lpSecurityDescriptor.is_null());
        assert_eq!(attrs.bInheritHandle, 0);

        // And the file variant's DACL really parses out of the descriptor.
        owner_only_dacl(&file_sddl(&sid)).expect("extract the owner-only file DACL");
    }

    /// An elevated deck's pipes refuse the same user's ordinary programs, and
    /// an ordinary deck's do not name a level at all.
    #[test]
    fn only_an_elevated_decks_pipe_has_a_high_integrity_label() {
        let sid = current_user_sid().expect("read the current user SID");
        assert_eq!(own_sddl(&sid, false), pipe_sddl(&sid));
        let elevated = own_sddl(&sid, true);
        let label = elevated.strip_prefix(&pipe_sddl(&sid));
        // Reading, writing and executing from below are all refused.
        assert_eq!(label, Some("S:(ML;;NWNRNX;;;HI)"));
        security_descriptor_from_sddl(&elevated).expect("Windows reads the description");
    }

    /// The pipe this process really makes, labelled or not as it runs elevated
    /// or not, still serves this process.
    #[tokio::test]
    async fn a_pipe_made_for_this_processs_level_can_be_connected_to() {
        use crate::platform::ipc::{IpcListener, IpcStream};
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let elevated = runs_elevated().expect("read this process's level");
        let pipe = std::path::PathBuf::from(format!(
            r"\\.\pipe\dot-agent-deck-test-label-{}",
            std::process::id()
        ));
        let listener = IpcListener::bind(&pipe).expect("bind");
        let connecting = tokio::spawn(async move { IpcStream::connect(&pipe).await });
        let mut server = listener.accept().await.expect("accept");
        let mut client = connecting
            .await
            .unwrap()
            .unwrap_or_else(|error| panic!("elevated: {elevated}: {error}"));
        client.write_all(b"ask").await.expect("write");
        let mut asked = [0; 3];
        server.read_exact(&mut asked).await.expect("read");
        assert_eq!(&asked, b"ask");
    }

    /// Run a program of Windows' own, requiring success.
    fn system_run(name: &str, args: &[&str]) {
        let program = crate::platform::exe_lookup::system_program(name).expect("System32");
        let out = std::process::Command::new(program)
            .args(args)
            .output()
            .expect("run a system program");
        assert!(out.status.success(), "{name} {args:?}: {out:?}");
    }

    /// `icacls <path> /grant *S-1-5-32-545:<rights>`, `BUILTIN\Users`.
    pub(crate) fn grant_users(path: &Path, rights: &str) {
        let path = path.to_str().expect("UTF-8 path");
        system_run(
            "icacls.exe",
            &[path, "/grant", &format!("*S-1-5-32-545:{rights}")],
        );
    }

    pub(crate) fn junction(link: &Path, target: &Path) {
        let (link, target) = (link.to_str().unwrap(), target.to_str().unwrap());
        system_run("cmd.exe", &["/d", "/c", "mklink", "/J", link, target]);
    }

    /// `<dir>\app\deck.exe`, an empty file.
    fn program_in(dir: &Path) -> std::path::PathBuf {
        let app = dir.join("app");
        std::fs::create_dir_all(&app).expect("create the folder");
        let exe = app.join("deck.exe");
        std::fs::write(&exe, b"").expect("create the file");
        exe
    }

    /// PRD #164, the logon task's program. The temp dir is in the user's
    /// profile, so this is also "a copy under the profile is accepted".
    #[test]
    fn a_program_is_refused_when_users_can_replace_it_or_what_leads_to_it() {
        let fresh = || {
            let dir = crate::test_temp::tempdir().expect("tempdir");
            let exe = program_in(dir.path());
            assert_eq!(
                untrusted_path_writer(&exe),
                None,
                "a copy of the user's own"
            );
            (dir, exe)
        };

        let (_dir, exe) = fresh();
        grant_users(&exe, "(M)");
        let reason = untrusted_path_writer(&exe).expect("a file Users can modify");
        assert!(
            reason.contains("deck.exe` can be changed by") && reason.contains("S-1-5-32-545"),
            "{reason}"
        );

        let (_dir, exe) = fresh();
        grant_users(exe.parent().unwrap(), "(WD)");
        let reason = untrusted_path_writer(&exe).expect("a DLL could be put beside it");
        assert!(reason.contains("app` can be changed by"), "{reason}");

        let (dir, exe) = fresh();
        grant_users(dir.path(), "(WD,AD)");
        assert_eq!(
            untrusted_path_writer(&exe),
            None,
            "adding to a folder further up replaces nothing"
        );
        grant_users(dir.path(), "(DC)");
        assert!(
            untrusted_path_writer(&exe).is_some(),
            "renaming `app` away does"
        );

        let (dir, exe) = fresh();
        assert!(untrusted_path_writer(&dir.path().join("missing.exe")).is_some());
        assert!(
            untrusted_path_writer(exe.parent().unwrap()).is_some(),
            "no file"
        );
    }

    /// PRD #2828: where the deck starts an agent nobody asked for.
    #[test]
    fn a_project_is_refused_when_users_can_change_it_or_put_another_in_its_place() {
        let fresh = || {
            let dir = crate::test_temp::tempdir().expect("tempdir");
            let project = dir.path().join("project");
            std::fs::create_dir(&project).unwrap();
            assert_eq!(
                untrusted_folder_writer(&project, None),
                None,
                "in the profile"
            );
            (dir, project)
        };
        let (_dir, project) = fresh();
        grant_users(&project, "(WD)");
        let reason = untrusted_folder_writer(&project, None).expect("a file could be added");
        assert!(reason.contains("project` can be changed by"), "{reason}");

        let (dir, project) = fresh();
        grant_users(dir.path(), "(WD,AD)");
        assert_eq!(
            untrusted_folder_writer(&project, None),
            None,
            "as `C:\\` is"
        );
        grant_users(dir.path(), "(DC)");
        assert!(untrusted_folder_writer(&project, None).is_some());
        assert!(untrusted_folder_writer(&project.join("missing"), None).is_some());
    }

    /// Codex's sandbox entry for a folder, and a home that records it.
    const SANDBOX: &str = "S-1-5-21-2391346014-4142345832-1157225024-1054383913";

    /// Give `sid` Modify on the folder `path` and what is in it, besides this
    /// user. `icacls` cannot: it refuses a SID that names no account.
    fn grant_modify(path: &Path, sids: &[&str]) {
        let ours = current_user_sid().unwrap();
        let mut sddl = format!("D:P(A;OICI;FA;;;{ours})");
        for sid in sids {
            sddl += &format!("(A;OICI;0x1301bf;;;{sid})");
        }
        apply_dacl_to_path(path, &owner_only_dacl(&sddl).unwrap()).unwrap();
    }

    fn codex_home_for(root: &Path, folder: &Path, sid: &str) -> std::path::PathBuf {
        let home = root.join("codex-home");
        std::fs::create_dir_all(&home).unwrap();
        let key = folder
            .to_str()
            .unwrap()
            .replace('\\', "/")
            .to_ascii_lowercase();
        std::fs::write(
            home.join("cap_sid"),
            serde_json::json!({ "workspace": "S-1-5-21-1-2-3-4", "readonly": "S-1-5-21-5-6-7-8",
                "workspace_by_cwd": { key: sid } })
            .to_string(),
        )
        .unwrap();
        home
    }

    /// Issue #3108: a folder Codex's own sandbox was given is still only the
    /// user's, while another account's entry, one nobody recorded, and a record
    /// another account could have written keep it refused.
    #[test]
    fn only_the_entry_codex_recorded_for_its_sandbox_is_passed_over() {
        let root = crate::test_temp::tempdir().expect("tempdir");
        let project = root.path().join("project");
        let below = project.join("sub");
        std::fs::create_dir_all(&below).unwrap();
        assert!(names_no_account(SANDBOX), "Windows knows no such account");
        assert!(!names_no_account("S-1-5-32-545"));
        let home = codex_home_for(root.path(), &project, SANDBOX);
        let home = Some(home.as_path());
        // As on a computer in no domain, wherever the test runs.
        let judged = |path: &Path, home: Option<&Path>| {
            untrusted_writer_on_the_way(path, true, home, || true)
        };

        grant_modify(&project, &[SANDBOX]);
        assert_eq!(judged(&project, home), None);
        assert_eq!(judged(&below, home), None, "handed down");
        // In a domain that does not reply, Windows finds no account either.
        let reason = untrusted_writer_on_the_way(&project, true, home, || false)
            .expect("an answer that proves nothing");
        assert!(reason.contains(SANDBOX), "{reason}");
        let reason = judged(&project, None).expect("without the record");
        assert!(reason.contains(SANDBOX), "{reason}");
        assert!(
            untrusted_path_writer(&program_in(&project)).is_some(),
            "a program is judged without the exception"
        );

        let shared = home.unwrap().to_str().unwrap().replacen(':', "$", 1);
        let shared = format!(r"\\localhost\{shared}");
        assert!(
            judged(&project, Some(Path::new(&shared))).is_some(),
            "a record on the network"
        );

        let unrecorded = "S-1-5-21-2391346014-4142345832-1157225024-1054383914";
        for other in [unrecorded, "S-1-5-32-545"] {
            grant_modify(&project, &[SANDBOX, other]);
            let reason = judged(&project, home).expect(other);
            assert!(reason.contains(other), "{reason}");
        }

        grant_modify(&project, &[SANDBOX]);
        assert_eq!(judged(&project, home), None);
        let record = home.unwrap().join("cap_sid");
        grant_users(&record, "(M)");
        assert!(judged(&project, home).is_some(), "the file");
        std::fs::remove_file(&record).unwrap();
        codex_home_for(root.path(), &project, SANDBOX);
        assert_eq!(judged(&project, home), None);
        grant_users(home.unwrap(), "(WD)");
        assert!(judged(&project, home).is_some(), "its folder");
    }

    /// A record that names a real account does not let it in.
    #[test]
    fn a_recorded_identifier_that_is_an_account_is_refused() {
        let root = crate::test_temp::tempdir().expect("tempdir");
        let project = root.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let ours = current_user_sid().unwrap();
        let guest = format!("{}-501", ours.rsplit_once('-').unwrap().0);
        let home = codex_home_for(root.path(), &project, &guest);
        grant_modify(&project, &[&guest]);
        let reason = untrusted_folder_writer(&project, Some(&home)).expect("another account");
        assert!(reason.contains(&guest), "{reason}");
    }

    /// Scoop's layout: `apps\<app>\current` is a junction to the version.
    #[test]
    fn a_junction_is_judged_and_followed() {
        let dir = crate::test_temp::tempdir().expect("tempdir");
        let exe = program_in(dir.path());
        let link = dir.path().join("current");
        junction(&link, exe.parent().unwrap());
        let through = link.join("deck.exe");
        assert_eq!(untrusted_path_writer(&through), None);

        grant_users(exe.parent().unwrap(), "(WD)");
        let reason = untrusted_path_writer(&through).expect("where the link leads is judged");
        assert!(reason.contains("app` can be changed by"), "{reason}");

        // The link itself, under a folder that is fine, leading to one that is.
        let safe = program_in(&dir.path().join("second"));
        let link = dir.path().join("retargetable");
        junction(&link, safe.parent().unwrap());
        system_run(
            "icacls.exe",
            &[link.to_str().unwrap(), "/L", "/grant", "*S-1-5-32-545:(WA)"],
        );
        let reason = untrusted_path_writer(&link.join("deck.exe")).expect("a link others can set");
        assert!(reason.contains("retargetable`"), "{reason}");
    }

    /// The places a program is usually put, with the permissions Windows gives
    /// them. `ProgramData` is where `scoop install --global` installs.
    #[test]
    fn the_usual_install_places_have_the_expected_answer() {
        struct Remove(std::path::PathBuf);
        impl Drop for Remove {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let cmd = crate::platform::exe_lookup::system_program("cmd.exe").unwrap();
        assert_eq!(untrusted_path_writer(&cmd), None, "what Windows ships");

        let mut drive = std::env::var_os("SystemDrive").unwrap();
        drive.push(r"\");
        for parent in [
            std::path::PathBuf::from(std::env::var_os("ProgramData").unwrap()),
            std::path::PathBuf::from(drive),
        ] {
            let dir = parent.join(format!("dad-test-{}", std::process::id()));
            let _remove = Remove(dir.clone());
            let exe = program_in(&dir);
            let reason = untrusted_path_writer(&exe);
            eprintln!("{}: {reason:?}", exe.display());
            assert!(
                reason.is_some(),
                "a folder made under {} lets every user add files",
                parent.display()
            );
        }
    }

    /// `cmd.exe` is accepted by its local path and refused through a share of
    /// the same disk, whose files carry the same permissions: by the share's
    /// own name, through a drive letter mapped to it, and through a link.
    #[test]
    fn a_program_on_a_network_path_is_refused() {
        struct Unmap(String);
        impl Drop for Unmap {
            fn drop(&mut self) {
                let net = crate::platform::exe_lookup::system_program("net.exe").unwrap();
                let _ = std::process::Command::new(net)
                    .args(["use", &self.0, "/delete", "/y"])
                    .output();
            }
        }
        let cmd = crate::platform::exe_lookup::system_program("cmd.exe").unwrap();
        assert_eq!(untrusted_path_writer(&cmd), None, "the local path");
        let refused = |path: &Path| {
            let reason = untrusted_path_writer(path)
                .unwrap_or_else(|| panic!("{} was accepted", path.display()));
            assert!(reason.contains("is on the network"), "{reason}");
        };

        // `C:\Windows\…` as `\\localhost\C$\Windows\…`, the share every Windows
        // has for its administrators. A developer who is not one cannot open it.
        let local = cmd.to_str().unwrap();
        let (drive, rest) = local.split_once(':').unwrap();
        let share = format!(r"\\localhost\{drive}$");
        let shared = std::path::PathBuf::from(format!("{share}{rest}"));
        if std::fs::metadata(&shared).is_err() && std::env::var_os("CI").is_none() {
            eprintln!("SKIP: {} cannot be opened", shared.display());
            return;
        }
        assert!(shared.is_file(), "{} cannot be opened", shared.display());
        refused(&shared);
        refused(Path::new(&format!(
            r"\\?\UNC\localhost\{drive}$\{}",
            rest.trim_start_matches('\\')
        )));

        let letter = ('P'..='Z')
            .rev()
            .map(|letter| format!("{letter}:"))
            .find(|letter| !Path::new(&format!(r"{letter}\")).exists())
            .expect("a free drive letter");
        system_run("net.exe", &["use", &letter, &share, "/persistent:no"]);
        let _unmap = Unmap(letter.clone());
        let mapped = std::path::PathBuf::from(format!("{letter}{rest}"));
        assert!(mapped.is_file(), "{} cannot be opened", mapped.display());
        refused(&mapped);

        let dir = crate::test_temp::tempdir().expect("tempdir");
        let link = dir.path().join("linked.exe");
        std::os::windows::fs::symlink_file(&shared, &link).expect("a link to the share");
        refused(&link);
    }

    #[test]
    fn the_staging_folder_must_be_the_users_own_and_no_link() {
        let dir = crate::test_temp::tempdir().expect("tempdir");
        let own = dir.path().join("own");
        std::fs::create_dir(&own).unwrap();
        grant_users(&own, "(M)");
        make_own_dir_private(&own).expect("the user's own folder");
        let handle = open_itself(&own, 0).unwrap();
        verify_dacl_owner_only(handle.as_raw_handle() as HANDLE).expect("now private");
        make_own_dir_private(&own).expect("and again");

        let link = dir.path().join("link");
        junction(&link, &own);
        let why = make_own_dir_private(&link).unwrap_err();
        assert!(why.contains("link"), "{why}");
        let file = dir.path().join("file");
        std::fs::write(&file, b"").unwrap();
        assert!(make_own_dir_private(&file).is_err());
    }

    /// With a real second account: its folder is refused as a staging folder
    /// although this user may change that folder's permissions, and so is a
    /// program in it.
    #[test]
    fn another_users_folder_is_refused_second_account() {
        struct Remove(std::path::PathBuf);
        impl Drop for Remove {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let Some(other) = crate::platform::second_account::SecondAccount::create() else {
            return;
        };
        let dir = std::path::PathBuf::from(std::env::var_os("ProgramData").unwrap())
            .join(format!("dad-test-other-{}", std::process::id()));
        let _remove = Remove(dir.clone());
        other
            .run(|| std::fs::create_dir(&dir))
            .expect("the other account creates the folder");
        assert!(
            open_itself(&dir, WRITE_DAC).is_ok(),
            "this user can change its permissions, so doing that proved nothing"
        );
        let why = make_own_dir_private(&dir).unwrap_err();
        assert!(
            why.contains("belongs to") && why.contains(other.name()),
            "{why}"
        );
        let exe = dir.join("deck.exe");
        std::fs::write(&exe, b"").unwrap();
        let reason = untrusted_path_writer(&exe).expect("the other account's folder");
        assert!(
            reason.contains("belongs to") && reason.contains(other.name()),
            "{reason}"
        );
    }

    /// A malformed SDDL string must be an error, never a silent fall back to the
    /// default (`Everyone`-readable) descriptor.
    #[test]
    fn a_broken_sddl_string_fails_closed() {
        assert!(security_descriptor_from_sddl("this is not sddl").is_err());
        // `D:NO_ACCESS_CONTROL` is valid SDDL for a NULL DACL — i.e. "grant
        // everyone everything". It must not survive DACL extraction.
        assert!(owner_only_dacl("D:NO_ACCESS_CONTROL").is_err());
    }

    /// Open a secret-bearing file exactly the way the three production writers do
    /// — `write`/`create`/`truncate` plus the create-mode seam, which is what puts
    /// `WRITE_DAC` on the handle. A test that opened it any other way would be
    /// testing a handle production never produces.
    fn open_like_a_config_writer(path: &Path) -> std::fs::File {
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).write(true).truncate(true);
        set_create_mode_owner_only(&mut opts);
        opts.open(path).expect("open the secret-bearing file")
    }

    /// Render `sd`'s `D:` clause as SDDL.
    ///
    /// Shared by both sides of the comparison in the test below, which is what
    /// makes that comparison meaningful: this renderer normalizes a trustee to its
    /// well-known abbreviation where one exists (`LA` for the built-in
    /// Administrator — who the CI runner happens to be), so only two strings that
    /// both came through it can be compared.
    fn render_dacl_sddl(sd: PSECURITY_DESCRIPTOR) -> String {
        let mut wide: *mut u16 = ptr::null_mut();
        // SAFETY: `sd` is a live descriptor owned by the caller, `wide` is a valid
        // out-pointer, and a null length pointer is the documented "do not report
        // the length" form. On success the callee hands back a `LocalAlloc`'d
        // NUL-terminated string, taken over below.
        let ok = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut wide,
                ptr::null_mut(),
            )
        };
        assert_ne!(
            ok,
            0,
            "render a DACL as SDDL: {}",
            io::Error::last_os_error()
        );
        // SAFETY: `wide` is the NUL-terminated `LocalAlloc`'d string just handed
        // back, and nothing else refers to it.
        unsafe { take_local_wide_string(wide) }
    }

    /// The DACL the kernel actually stored for `file`, rendered as SDDL.
    ///
    /// Reading it back is the point: `set_file_owner_only` returning `Ok` is also
    /// consistent with a DACL that kept its inherited ACEs, and "inherited ACEs
    /// survived" is precisely the hole this milestone exists to close.
    fn stored_dacl_sddl(file: &std::fs::File) -> String {
        let mut dacl: *mut ACL = ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: the handle is live and owned by `file`; `dacl`/`sd` are valid
        // out-pointers and the nulls are the documented "do not report this
        // component" form. On success one `LocalAlloc`'d descriptor comes back,
        // freed by the guard below.
        let rc = unsafe {
            GetSecurityInfo(
                file.as_raw_handle() as HANDLE,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut dacl,
                ptr::null_mut(),
                &mut sd,
            )
        };
        win32_error_to_result(rc, "GetSecurityInfo (read the stored file DACL back)")
            .expect("read the stored DACL back");
        let sd = OwnedSecurityDescriptor(sd);
        render_dacl_sddl(sd.0)
    }

    /// The file/dir ACL half, end to end against the real filesystem: a directory
    /// and a file both take the protected owner-only DACL, re-applying is
    /// idempotent (`ensure_owner_only_dir` re-applies on every call by design),
    /// and the DACL the kernel kept for the file really is "us, and nobody else".
    #[test]
    fn owner_only_dacls_apply_to_a_real_dir_and_file() {
        let root = tempfile::tempdir().expect("tempdir");
        let dir = root.path().join("state").join("nested");

        ensure_owner_only_dir(&dir).expect("create + ACL a fresh dir");
        ensure_owner_only_dir(&dir).expect("re-applying to an existing dir must work");
        create_owner_only_dir(&dir).expect("create-only on an existing dir is a no-op");
        create_owner_only_dir(&root.path().join("fresh")).expect("create-only on a fresh dir");

        let file = open_like_a_config_writer(&dir.join("secrets.toml"));
        set_file_owner_only(&file).expect("apply the owner-only file DACL");
        set_file_owner_only(&file).expect("re-applying must be idempotent");

        let sid = current_user_sid().expect("read the current user SID");
        let stored = stored_dacl_sddl(&file);

        // Protected — nothing the parent directory says can loosen this file.
        // Flags render before the first ACE (`D:PAI(A;;…)`), so assert on the set
        // rather than a fixed order.
        let flags = stored.trim_start_matches("D:").split('(').next();
        assert!(
            flags.is_some_and(|f| f.contains('P')),
            "the stored DACL must be protected: {stored}"
        );
        assert_eq!(
            stored.matches('(').count(),
            1,
            "exactly one ACE — a second one means another principal kept access to a \
             secret-bearing file: {stored}"
        );

        // …and that one ACE is exactly the one we meant to store — trustee, type,
        // rights and ACE flags all. Compared against our intended descriptor after
        // a round trip through the *same* renderer, not against a `S-1-5-…` string:
        // the renderer normalizes well-known trustees to abbreviations (`LA` for
        // the built-in Administrator, which is who the CI runner is), so matching a
        // raw SID literal fails on an ACL that is perfectly correct.
        let intended = security_descriptor_from_sddl(&file_sddl(&sid))
            .expect("build the descriptor we intended to store");
        let ace_of = |sddl: &str| {
            let at = sddl
                .find('(')
                .unwrap_or_else(|| panic!("an SDDL DACL must contain an ACE: {sddl}"));
            sddl[at..].to_string()
        };
        assert_eq!(
            ace_of(&stored),
            ace_of(&render_dacl_sddl(intended.0)),
            "the stored ACE must be the owner-only ACE we asked for: {stored}"
        );
    }

    /// The accounts `path`'s stored DACL allows anything, whoever may open it.
    fn allowed_on(path: &Path) -> Vec<String> {
        let file = open_itself(path, READ_CONTROL).expect("open to read the permissions");
        let dacl = read_dacl(file.as_raw_handle() as HANDLE).expect("read the DACL");
        assert!(dacl.present, "no DACL, which lets everyone in");
        dacl.aces
            .into_iter()
            .filter(|ace| ace.kind != super::super::ACE_DENIED)
            .map(|ace| ace.sid)
            .collect()
    }

    /// PRD #2828: a file that was in the folder before it was locked, such as
    /// the copy of the logon task `daemon install` writes, can still be read
    /// and written afterwards, and so can a file put there later; each lets in
    /// the owner alone, although other users could read the folder before.
    #[test]
    fn locking_a_folder_keeps_its_files_usable_by_the_owner_alone() {
        let root = crate::test_temp::tempdir().expect("tempdir");
        let dir = root.path().join("state");
        std::fs::create_dir(&dir).unwrap();
        grant_users(&dir, "(OI)(CI)(M)");
        let sub = dir.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let (before, below) = (dir.join("daemon-task.xml"), sub.join("note"));
        std::fs::write(&before, "one").unwrap();
        std::fs::write(&below, "one").unwrap();
        assert!(
            allowed_on(&before).contains(&"S-1-5-32-545".to_string()),
            "precondition: other users could read it"
        );

        let ours = current_user_sid().unwrap();
        for text in ["two", "three"] {
            ensure_owner_only_dir(&dir).unwrap();
            let after = dir.join(format!("later-{text}"));
            for file in [&before, &below, &after] {
                std::fs::write(file, text)
                    .unwrap_or_else(|e| panic!("write {} ({text}): {e}", file.display()));
                assert_eq!(std::fs::read_to_string(file).unwrap(), text);
                assert_eq!(
                    allowed_on(file),
                    std::slice::from_ref(&ours),
                    "{}",
                    file.display()
                );
            }
            assert_eq!(allowed_on(&dir), std::slice::from_ref(&ours));
        }
    }

    /// PRD #2828: a version before this one locked the folder with an entry its
    /// files did not inherit, which left the files in it letting nobody in.
    /// Locking the folder again gives them back to the owner, and to nobody
    /// else; a file with protected permissions of its own keeps them.
    #[test]
    fn locking_a_folder_gives_back_the_files_an_earlier_version_shut() {
        let root = crate::test_temp::tempdir().expect("tempdir");
        let dir = root.path().join("state");
        std::fs::create_dir(&dir).unwrap();
        let shut = dir.join("daemon.log");
        std::fs::write(&shut, "log").unwrap();
        let secret = dir.join("secrets.toml");
        set_file_owner_only(&open_like_a_config_writer(&secret)).unwrap();

        let ours = current_user_sid().unwrap();
        apply_dacl_to_path(
            &dir,
            &owner_only_dacl(&format!("D:P(A;;FA;;;{ours})")).unwrap(),
        )
        .unwrap();
        let refused = std::fs::read(&shut).expect_err("precondition: the file is shut");
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
        let protected = allowed_on(&secret);

        ensure_owner_only_dir(&dir).unwrap();
        assert_eq!(
            std::fs::read_to_string(&shut).expect("read it again"),
            "log"
        );
        assert_eq!(allowed_on(&shut), [ours]);
        assert_eq!(allowed_on(&secret), protected);
    }

    /// The other half of the create-mode contract: the seam asks for `WRITE_DAC`
    /// on top of `GENERIC_WRITE`, which is the whole reason the handle-based DACL
    /// write above can succeed. Pinned as data so a future "simplification" back
    /// to a no-op fails here rather than at run time on a Windows host.
    #[test]
    fn the_create_mode_seam_requests_write_dac() {
        assert_eq!(OWNER_ONLY_WRITE_ACCESS & WRITE_DAC, WRITE_DAC);
        assert_eq!(OWNER_ONLY_WRITE_ACCESS & GENERIC_WRITE, GENERIC_WRITE);
        // Issue #331: the readable variant keeps both and adds the read.
        assert_eq!(
            OWNER_ONLY_READ_WRITE_ACCESS & OWNER_ONLY_WRITE_ACCESS,
            OWNER_ONLY_WRITE_ACCESS
        );
        assert_eq!(OWNER_ONLY_READ_WRITE_ACCESS & GENERIC_READ, GENERIC_READ);
    }
}
