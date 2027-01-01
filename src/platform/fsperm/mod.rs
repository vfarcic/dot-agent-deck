//! Filesystem security: owner-only dirs/files, the socket-bind umask dance,
//! and endpoint trust verification (PRD #42 M1, lifted from `daemon.rs`,
//! `daemon_attach.rs`, `remote.rs`, `schedule_cli.rs`; real Windows behavior in
//! PRD #163 M4).
//!
//! Unix is the uniform mode-bit model (`umask`/0o700/0o600/`is_socket`+uid
//! checks). Windows splits this into a pipe security descriptor + explicit
//! protected DACLs on the state/config dirs and the secret-bearing files +
//! server-SID verification on every client connect.
//!
//! Each `cfg(unix)` permission site was audited individually rather than
//! blanket-`cfg`'d away. The audit is not just prose: [`SITE_AUDIT`] is the
//! machine-readable table, one row per exported function, and
//! [`tests::every_permission_site_has_a_windows_counterpart_or_a_justification`]
//! fails the build if any row claims a Windows no-op without saying why.

/// Issue #3108: which entry of a folder Codex's own sandbox made.
#[cfg_attr(not(windows), allow(dead_code))]
mod codex_sandbox;
/// PRD #164: who besides the user could change a Windows object.
#[cfg_attr(not(windows), allow(dead_code))]
mod foreign_writer;
/// PRD #1666 part 3 (Q35-03): the Linux view the export path rule walks.
/// It changes no permission, so it has no [`SITE_AUDIT`] row.
#[cfg(target_os = "linux")]
pub mod fs_view;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

// NOTE: adding an entry here means adding a row to [`SITE_AUDIT`] below — the
// PRD #163 requirement is that no permission site silently loses a security
// property on Windows.
#[cfg(unix)]
pub use unix::{
    bind_owner_only, create_owner_only_dir, ensure_owner_only_dir, set_create_mode_owner_only,
    set_create_mode_owner_only_readable, set_endpoint_mode_owner_only, set_file_owner_only,
    verify_endpoint_trusted,
};
// The Windows list carries extras with no Unix counterpart to export —
// `pipe_security_descriptor` / `OwnedSecurityDescriptor` /
// `verify_object_owner_is_current_user`, which together close PRD #163's
// [BLOCKER]. On Unix those same two properties *are* the socket's 0o600 mode and
// `verify_endpoint_trusted`'s `stat`, so there is nothing to name. Likewise
// `verify_file_owner_is_current_user`, whose Unix counterpart is a caller's own
// `metadata.uid()` comparison.
#[cfg(windows)]
pub use windows::{
    OwnedSecurityDescriptor, create_owner_only_dir, ensure_owner_only_dir,
    pipe_security_descriptor, set_create_mode_owner_only, set_create_mode_owner_only_readable,
    set_endpoint_mode_owner_only, set_file_owner_only, verify_endpoint_trusted,
    verify_file_owner_is_current_user, verify_object_owner_is_current_user,
};
// Windows-only, for the receipt spool's trusted traversal (PRD #1666): a
// directory created with its owner-only DACL in the same call, the stored DACL
// read back from a handle, and the check that refuses anything wider. Their
// Unix counterparts are `mkdirat(…, 0o700)` and an `fstat` mode check, which
// the spool does itself.
#[cfg(windows)]
pub(crate) use windows::{
    create_dir_owner_only, only_this_user_writes, others_can_change, others_can_open,
    verify_dacl_owner_only,
};
/// PRD #2828: what a team's instructions need of a folder and a file.
#[cfg(windows)]
pub(crate) use windows::{
    create_file_owner_only, is_on_network, keep_others_from_changing, keeps_permissions,
};
// Windows-only (PRD #2828): whether this process runs as administrator, which
// decides the label on its pipes.
#[cfg(all(windows, test))]
pub(crate) use windows::object_label;
#[cfg(windows)]
pub(crate) use windows::runs_elevated;
// What an agent's job is made and checked with (PRD #2828).
#[cfg(windows)]
pub(crate) use windows::{object_owner_sid, own_sddl};
// Windows-only, for the usage records the deck reads (PRD #2828). Its Unix
// counterpart is the reader's own `metadata.uid()` comparison.
#[cfg(all(windows, test))]
pub(crate) use windows::read_dacl;
#[cfg(windows)]
pub(crate) use windows::security_descriptor_from_sddl;
#[cfg(windows)]
pub(crate) use windows::verify_owner_is_user_or_administrators;
// Windows-only (PRD #164): whether someone else could replace a program or edit
// a task, and the upgrade staging folder's owner check. Their Unix
// counterparts are `platform::paths::untrusted_writer` and the staging code's
// own `metadata.uid()` comparison.
#[cfg(windows)]
pub(crate) use windows::{
    make_own_dir_private, task_descriptor_untrusted_writer, untrusted_folder_writer,
    untrusted_path_writer,
};
// Windows-only (PRD #2662), for the cluster deck's saved state: a file opened
// without following a link, and refused when someone else could have written
// it. Their Unix counterparts are `O_NOFOLLOW` and `cluster_state`'s own
// `metadata.uid()` and write-bit checks.
#[cfg(windows)]
pub(crate) use windows::{refuse_untrusted_file, set_open_without_following};

// For tests elsewhere that need a file or folder somebody else can change, or a
// link that takes no privilege to create.
#[cfg(all(windows, test))]
pub(crate) use windows::tests::{grant_users, junction};

// Issue #3108: what a restore test may expect depends on it.
#[cfg(all(windows, test))]
pub(crate) use windows::knows_every_account;

/// An access-allowed ACE (`ACCESS_ALLOWED_ACE_TYPE`).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const ACE_ALLOWED: u8 = 0;
/// An access-denied ACE (`ACCESS_DENIED_ACE_TYPE`).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const ACE_DENIED: u8 = 1;

/// One ACE of a stored DACL: its type and, for an allow or deny ACE, its
/// trustee's canonical SID string.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AceSummary {
    pub(crate) kind: u8,
    pub(crate) sid: String,
}

/// A stored DACL as data: whether one is present at all (a NULL DACL grants
/// everyone everything), whether it is protected from inheritance, and its
/// ACEs in order.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DaclSummary {
    pub(crate) present: bool,
    pub(crate) protected: bool,
    pub(crate) aces: Vec<AceSummary>,
}

/// Decide whether a stored DACL is owner-only (PRD #1666 §3): present,
/// protected, and granting access to `our_sid` alone. A deny ACE only removes
/// access, so it is accepted; any other ACE type is refused because it cannot
/// be vouched for. The pure-data core of the spool's Windows directory check,
/// testable on every platform.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn dacl_is_owner_only(dacl: &DaclSummary, our_sid: &str) -> Result<(), String> {
    if our_sid.is_empty() {
        return Err("the current user's SID is empty".to_string());
    }
    if !dacl.present {
        return Err("it has no DACL, which grants everyone access".to_string());
    }
    if !dacl.protected {
        return Err("its DACL is not protected, so it inherits its parent's ACEs".to_string());
    }
    for ace in &dacl.aces {
        match ace.kind {
            ACE_ALLOWED if ace.sid.eq_ignore_ascii_case(our_sid) => {}
            ACE_ALLOWED => return Err(format!("its DACL grants access to {}", ace.sid)),
            ACE_DENIED => {}
            other => return Err(format!("its DACL holds an ACE of type {other}")),
        }
    }
    Ok(())
}

/// Decide whether an endpoint owned by `owner_sid` is trusted, given that we are
/// `our_sid` (PRD #163 M4). Both are canonical SID strings (`S-1-5-21-…`).
///
/// This is the pure-data core of the Windows [BLOCKER] check — the analogue of
/// Unix's `metadata.uid() != our_uid` comparison — split out so its fail-closed
/// rules are unit-testable on every platform, including the Linux CI job where
/// the `#[cfg(windows)]` caller does not exist.
///
/// Fails closed on anything it cannot affirmatively vouch for: an empty owner, an
/// empty "us", or any mismatch. Comparison is ASCII-case-insensitive purely as
/// belt and braces — `ConvertSidToStringSidW` renders SIDs uppercase and both
/// sides come from it, so the two can only differ by *value*.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn endpoint_owner_is_trusted(owner_sid: &str, our_sid: &str) -> Result<(), String> {
    if our_sid.is_empty() {
        return Err("the current user's SID is empty".to_string());
    }
    if owner_sid.is_empty() {
        return Err("the endpoint has no owner SID".to_string());
    }
    if !owner_sid.eq_ignore_ascii_case(our_sid) {
        return Err(format!(
            "owned by SID {owner_sid} (expected {our_sid}) — another user may have created this \
             endpoint"
        ));
    }
    Ok(())
}

/// Decide whether a **file the process created with a default security
/// descriptor** is ours, given its owner SID, our user SID and our token's
/// default owner SID (`TokenOwner`). All canonical SID strings.
///
/// [`endpoint_owner_is_trusted`] accepts only the user SID, which is right for
/// the pipe and the spawn mutex because both are created with an explicit
/// `O:<our-sid>`. A file written without one is owned by the token's default
/// owner instead, and under an elevated administrator token that is
/// `BUILTIN\Administrators`, so the user-SID rule refuses our own file. This
/// accepts either SID and nothing else. It stays a real check because Windows
/// lets a process set an object's owner only to its user SID or to a group its
/// token marks as owner-assignable (an arbitrary owner needs
/// `SeRestorePrivilege`). Administrators is owner-assignable only in an elevated
/// administrator token, which already outranks the daemon's user. For an
/// ordinary token the default owner *is* the user SID, so this is exactly
/// [`endpoint_owner_is_trusted`].
///
/// Fails closed: an empty owner or user SID is refused, and an empty default
/// owner adds nothing.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn file_owner_is_trusted(
    owner_sid: &str,
    our_sid: &str,
    default_owner_sid: &str,
) -> Result<(), String> {
    match endpoint_owner_is_trusted(owner_sid, our_sid) {
        Ok(()) => Ok(()),
        Err(_)
            if !default_owner_sid.is_empty()
                && owner_sid.eq_ignore_ascii_case(default_owner_sid) =>
        {
            Ok(())
        }
        Err(reason) => Err(reason),
    }
}

/// How a permission site upholds its security property on Windows.
///
/// The audit below is documentation the compiler can hold us to rather than
/// prose that drifts, so it is only *read* by its test — hence the allow.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowsCounterpart {
    /// A real Win32 mechanism enforces the same property.
    Enforced(&'static str),
    /// Deliberately does nothing on Windows. The payload must say *why* the
    /// property is not lost — see the audit test.
    JustifiedNoOp(&'static str),
}

/// One `cfg(unix)` permission site and how each platform upholds it.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy)]
pub(crate) struct PermissionSite {
    /// The exported seam function.
    pub(crate) function: &'static str,
    /// The Unix mechanism it lifts.
    pub(crate) unix: &'static str,
    /// The Windows side of the story.
    pub(crate) windows: WindowsCounterpart,
}

/// **The PRD #163 per-site audit.** "Each `cfg(unix)` permission site must get a
/// Windows counterpart or a justified no-op — easy to under-implement and silently
/// drop a security property" (Edge Cases). One row per exported function; the test
/// below is the guard.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const SITE_AUDIT: &[PermissionSite] = &[
    PermissionSite {
        function: "bind_owner_only",
        unix: "the socket inode never exists at a wider mode than 0o600, without the process \
               umask being touched (issue #2734): on Linux fchmod(0o600) on the socket before \
               bind(2) at the endpoint; elsewhere bind(2) inside a fresh 0o700 staging \
               directory, chmod 0o600, then link(2) to the endpoint. The old umask(0o177) flip \
               remains only as the fallback for an endpoint neither route can serve",
        windows: WindowsCounterpart::JustifiedNoOp(
            "there is no window to close: the pipe's owner-only security descriptor is an \
             argument to CreateNamedPipeW, so the object never exists with any other DACL. \
             Strictly stronger than the umask dance, and there is no umask on Windows.",
        ),
    },
    PermissionSite {
        function: "ensure_owner_only_dir",
        unix: "an lstat refusal when the final component is itself a symlink (issue #669), then \
               DirBuilder::mode(0o700) plus an unconditional set_permissions(0o700) that repairs \
               a pre-existing loose directory",
        windows: WindowsCounterpart::Enforced(
            "create_dir_all plus an unconditional SetNamedSecurityInfoW protected \
             current-user-only DACL — the same repair-an-existing-dir semantics. The issue #669 \
             symlink refusal has NO counterpart here yet: SetNamedSecurityInfoW resolves by name \
             and follows a reparse point, so the same redirection shape is plausible and remains \
             unverified on Windows rather than known-absent. What narrows it is that creating a \
             reparse point needs Developer Mode or elevation, which an unelevated same-user \
             attacker does not have by default (docs/develop/windows-symlinks.md), and that no \
             Windows binaries are released",
        ),
    },
    PermissionSite {
        function: "create_owner_only_dir",
        unix: "DirBuilder::mode(0o700) only — an existing directory keeps its mode (PRD #127 S2)",
        windows: WindowsCounterpart::Enforced(
            "the same protected current-user-only DACL, applied only when we created the \
             directory, so an existing shared directory is never surprise-tightened",
        ),
    },
    PermissionSite {
        function: "set_create_mode_owner_only",
        unix: "OpenOptionsExt::mode(0o600) so the file is never created group/other-readable",
        windows: WindowsCounterpart::Enforced(
            "OpenOptionsExt::access_mode(GENERIC_WRITE | WRITE_DAC) — std::fs::OpenOptions has no \
             SECURITY_ATTRIBUTES hook, so the DACL cannot be supplied AT create time, but \
             WRITE_DAC on the handle is what lets set_file_owner_only apply it immediately after, \
             before the first content byte. Without that right the access check frozen at open \
             makes the DACL write fail ERROR_ACCESS_DENIED, so this is load-bearing, not a hint. \
             Residual: an EMPTY file exists under the inherited ACL for the length of one call.",
        ),
    },
    PermissionSite {
        function: "set_create_mode_owner_only_readable",
        unix: "the same OpenOptionsExt::mode(0o600); read access comes from .read(true), which \
               the mode does not touch",
        windows: WindowsCounterpart::Enforced(
            "OpenOptionsExt::access_mode(GENERIC_READ | GENERIC_WRITE | WRITE_DAC) — the \
             write-only mask plus the read a caller needs to inspect a file before rewriting it \
             on the same handle (issue #331). WRITE_DAC is kept, so set_file_owner_only still \
             applies the DACL before the first content byte, with the same empty-file residual.",
        ),
    },
    PermissionSite {
        function: "set_file_owner_only",
        unix: "fchmod(0o600) on the open handle, re-asserted before the atomic rename",
        windows: WindowsCounterpart::Enforced(
            "handle-based SetSecurityInfo with a protected current-user-only DACL — no second \
             name resolution for an attacker to redirect. Requires the WRITE_DAC that \
             set_create_mode_owner_only put on the handle",
        ),
    },
    PermissionSite {
        function: "set_endpoint_mode_owner_only",
        unix: "post-bind set_permissions(0o600) on the socket inode, defense in depth behind the \
               umask dance",
        windows: WindowsCounterpart::JustifiedNoOp(
            "a named pipe has no inode mode to restate after the fact; the owner-only property \
             is established at creation by the pipe security descriptor.",
        ),
    },
    PermissionSite {
        function: "verify_endpoint_trusted",
        unix: "lstat: is a socket (never a symlink), owned by our uid, mode 0o600 — out-of-band, \
               ahead of the connect. Since issue #1121 the connect itself is guarded too: a \
               peer-uid refusal (SO_PEERCRED / getpeereid) is welded into all three entry \
               points (IpcStream::connect, IpcClient::connect, IpcClient::connect_timeout), \
               which is what covers the replacement window a pathname check cannot",
        windows: WindowsCounterpart::Enforced(
            "GetSecurityInfo on the pipe handle compares the server's owner SID with ours. Also \
             welded into BOTH client entry points (IpcStream::connect and IpcClient::connect), \
             so on Windows every connection is verified whether or not a caller asks",
        ),
    },
];

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    const SID: &str = "S-1-5-21-3623811015-3361044348-30300820-1013";
    const OTHER_SID: &str = "S-1-5-21-3623811015-3361044348-30300820-1014";

    /// PRD #163 Edge Cases, mechanized: every permission site either has a real
    /// Windows mechanism or says in writing why doing nothing loses no security
    /// property. A future `JustifiedNoOp("")` — the shape a silently-dropped
    /// property takes — fails here.
    ///
    /// The typed bindings pin the table to the real exports: renaming or deleting
    /// a seam function stops this test *compiling*, which is the only way a table
    /// of strings can stay honest.
    #[test]
    fn every_permission_site_has_a_windows_counterpart_or_a_justification() {
        let _: fn(&Path) -> std::io::Result<()> = ensure_owner_only_dir;
        let _: fn(&Path) -> std::io::Result<()> = create_owner_only_dir;
        let _: fn(&mut std::fs::OpenOptions) = set_create_mode_owner_only;
        let _: fn(&mut std::fs::OpenOptions) = set_create_mode_owner_only_readable;
        let _: fn(&std::fs::File) -> std::io::Result<()> = set_file_owner_only;
        let _: fn(&Path) -> std::io::Result<()> = set_endpoint_mode_owner_only;
        let _: fn(&Path) -> Result<(), String> = verify_endpoint_trusted;
        #[cfg(unix)]
        let _: fn(&Path) -> std::io::Result<std::os::unix::net::UnixListener> = bind_owner_only;

        assert_eq!(
            SITE_AUDIT.len(),
            8,
            "every exported fsperm seam function needs exactly one audit row"
        );
        for site in SITE_AUDIT {
            assert!(
                !site.unix.is_empty(),
                "{}: no Unix mechanism",
                site.function
            );
            match site.windows {
                WindowsCounterpart::Enforced(how) => assert!(
                    !how.is_empty(),
                    "{}: claims enforcement but names no mechanism",
                    site.function
                ),
                WindowsCounterpart::JustifiedNoOp(why) => assert!(
                    why.len() > 40,
                    "{}: a Windows no-op needs a real justification, not a shrug",
                    site.function
                ),
            }
        }

        let mut names: Vec<_> = SITE_AUDIT.iter().map(|s| s.function).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), SITE_AUDIT.len(), "duplicate audit rows");
    }

    /// The exact sites the PRD calls out for the config-secret ACLs
    /// (`remotes.toml` / `schedules.toml` / `session.toml`) must be *enforced* on
    /// Windows, not no-ops — that item is release-gating, so "documented as
    /// missing" is not an acceptable resolution for it.
    #[test]
    fn the_config_secret_write_path_is_enforced_on_windows() {
        let row = |name: &str| {
            SITE_AUDIT
                .iter()
                .find(|s| s.function == name)
                .unwrap_or_else(|| panic!("no audit row for {name}"))
        };
        for name in [
            "set_file_owner_only",
            "ensure_owner_only_dir",
            "create_owner_only_dir",
            "verify_endpoint_trusted",
        ] {
            assert!(
                matches!(row(name).windows, WindowsCounterpart::Enforced(_)),
                "{name} must have a real Windows mechanism"
            );
        }
    }

    /// The pure-data core of the Windows [BLOCKER]: the *only* accepted case is
    /// "the endpoint's owner SID is exactly ours". This is the foreign-user
    /// denial, simulated at the level where it is decidable on any host.
    #[test]
    fn endpoint_owner_trust_accepts_only_our_own_sid() {
        endpoint_owner_is_trusted(SID, SID).expect("our own SID must be trusted");
        // Rendering case can't differ in practice, but must not be the thing that
        // decides a security question either way.
        endpoint_owner_is_trusted(&SID.to_lowercase(), SID).expect("case must not matter");
    }

    /// …and everything else is refused, with the foreign SID named in the reason
    /// so the operator can see who squatted the endpoint.
    #[test]
    fn endpoint_owner_trust_refuses_a_foreign_or_missing_owner() {
        let err = endpoint_owner_is_trusted(OTHER_SID, SID).expect_err("a foreign SID must fail");
        assert!(err.contains(OTHER_SID), "{err}");
        assert!(err.contains(SID), "{err}");

        // A one-digit difference is still a different user.
        assert!(endpoint_owner_is_trusted("S-1-5-18", SID).is_err());
        // Fail closed rather than treating "unknown" as "fine".
        assert!(endpoint_owner_is_trusted("", SID).is_err());
        assert!(endpoint_owner_is_trusted(SID, "").is_err());
        assert!(endpoint_owner_is_trusted("", "").is_err());
    }

    fn dacl(present: bool, protected: bool, aces: &[(u8, &str)]) -> DaclSummary {
        DaclSummary {
            present,
            protected,
            aces: aces
                .iter()
                .map(|(kind, sid)| AceSummary {
                    kind: *kind,
                    sid: sid.to_string(),
                })
                .collect(),
        }
    }

    /// The spool's Windows directory check accepts a present, protected DACL
    /// that grants access to us alone (a deny ACE only narrows it).
    #[test]
    fn an_owner_only_protected_dacl_is_accepted() {
        dacl_is_owner_only(&dacl(true, true, &[(ACE_ALLOWED, SID)]), SID).expect("owner only");
        dacl_is_owner_only(
            &dacl(true, true, &[(ACE_DENIED, OTHER_SID), (ACE_ALLOWED, SID)]),
            SID,
        )
        .expect("a deny ACE only removes access");
        dacl_is_owner_only(&dacl(true, true, &[]), SID).expect("an empty protected DACL");
    }

    /// …and refuses a missing or inheriting DACL, another principal's allow
    /// ACE, any ACE type it cannot vouch for, and an unknown "us".
    #[test]
    fn a_wider_or_inheriting_dacl_is_refused() {
        assert!(dacl_is_owner_only(&dacl(false, true, &[]), SID).is_err());
        assert!(dacl_is_owner_only(&dacl(true, false, &[(ACE_ALLOWED, SID)]), SID).is_err());
        let err = dacl_is_owner_only(
            &dacl(true, true, &[(ACE_ALLOWED, SID), (ACE_ALLOWED, OTHER_SID)]),
            SID,
        )
        .expect_err("another user's allow ACE");
        assert!(err.contains(OTHER_SID), "{err}");
        assert!(dacl_is_owner_only(&dacl(true, true, &[(ACE_ALLOWED, "S-1-1-0")]), SID).is_err());
        assert!(dacl_is_owner_only(&dacl(true, true, &[(9, SID)]), SID).is_err());
        assert!(dacl_is_owner_only(&dacl(true, true, &[(ACE_ALLOWED, SID)]), "").is_err());
    }

    /// `BUILTIN\Administrators`, the default owner of an elevated admin token.
    const ADMINISTRATORS: &str = "S-1-5-32-544";

    /// A file we created is owned by our user SID under an ordinary token and by
    /// the token's default owner under an elevated one; both are ours.
    #[test]
    fn file_owner_trust_accepts_our_sid_or_our_token_default_owner() {
        file_owner_is_trusted(SID, SID, SID).expect("an ordinary token's own file");
        file_owner_is_trusted(ADMINISTRATORS, SID, ADMINISTRATORS)
            .expect("an elevated token's own file is owned by its default owner");
        file_owner_is_trusted(SID, SID, ADMINISTRATORS)
            .expect("a file an unelevated run of the same user wrote");
        file_owner_is_trusted(&ADMINISTRATORS.to_lowercase(), SID, ADMINISTRATORS)
            .expect("case must not matter");
    }

    /// Anything else is refused: a foreign user's file, an Administrators-owned
    /// file when our token does not default to Administrators, and every
    /// missing value.
    #[test]
    fn file_owner_trust_refuses_any_other_owner() {
        let err = file_owner_is_trusted(OTHER_SID, SID, ADMINISTRATORS)
            .expect_err("a foreign user's file must fail");
        assert!(err.contains(OTHER_SID), "{err}");
        assert!(file_owner_is_trusted(ADMINISTRATORS, SID, SID).is_err());
        assert!(file_owner_is_trusted("", SID, SID).is_err());
        assert!(file_owner_is_trusted("", SID, "").is_err());
        assert!(file_owner_is_trusted(SID, "", "").is_err());
        assert!(file_owner_is_trusted(OTHER_SID, SID, "").is_err());
    }
}
