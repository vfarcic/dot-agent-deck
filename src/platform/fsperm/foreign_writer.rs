//! PRD #164: who besides the user could change a Windows object, decided from
//! its owner and its DACL.
//!
//! The Windows answer to the question [`crate::platform::paths`]'s
//! `untrusted_writer` asks of Unix owners and mode bits (issue #732). A
//! program the deck registers to run at every logon must be one nobody else
//! can replace, and a Task Scheduler task the deck updates must be one nobody
//! else can edit.
//!
//! Trusted, besides the user: SYSTEM and Administrators, which can do anything
//! on the machine anyway, and TrustedInstaller, which owns `C:\`,
//! `C:\Windows` and `C:\Program Files`. Every other account and group is not,
//! another administrator's own account included: nothing here asks which
//! groups an account is in.
//!
//! The decision is plain data, so its rules are tested on every host. Reading
//! the data, and walking a path, is `windows.rs`'s.

/// One entry of a stored DACL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AclEntry {
    pub(crate) kind: u8,
    pub(crate) flags: u8,
    pub(crate) mask: u32,
    /// The trustee's canonical SID string; empty for a kind whose layout is
    /// not known here.
    pub(crate) sid: String,
}

/// An object's owner and DACL. `dacl: None` is an object without one, which
/// grants everyone everything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Security {
    pub(crate) owner: String,
    pub(crate) dacl: Option<Vec<AclEntry>>,
}

/// What an object is to the question, which decides the rights that matter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    /// A directory on the way to the one holding the program. Adding entries
    /// to it replaces nothing: `C:\` lets every user create folders, and
    /// `C:\ProgramData` files too. Deleting or renaming what is in it, or the
    /// directory itself, does.
    Ancestor,
    /// The directory holding the program. Here an added file is enough:
    /// Windows looks for DLLs, and Rust's `Command` for helper programs, in
    /// the running program's own directory first.
    Holder,
    /// A symbolic link or junction on the way: it can be pointed elsewhere by
    /// whoever may write its data or attributes.
    Link,
    /// The program file.
    File,
    /// A Task Scheduler task, whose rights use the file ones.
    Task,
}

const WRITE_DATA: u32 = 0x2; // FILE_WRITE_DATA, FILE_ADD_FILE
const APPEND_DATA: u32 = 0x4; // FILE_APPEND_DATA, FILE_ADD_SUBDIRECTORY
const WRITE_EXTENDED_ATTRIBUTES: u32 = 0x10;
const DELETE_CHILD: u32 = 0x40;
const WRITE_ATTRIBUTES: u32 = 0x100;
const DELETE: u32 = 0x1_0000;
const WRITE_DAC: u32 = 0x4_0000;
const WRITE_OWNER: u32 = 0x8_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_EXECUTE: u32 = 0x2000_0000;

impl Role {
    /// The rights that let their holder change what runs.
    fn dangerous(self) -> u32 {
        let any = DELETE | WRITE_DAC | WRITE_OWNER | GENERIC_ALL;
        any | match self {
            Self::Ancestor => DELETE_CHILD,
            Self::Holder => DELETE_CHILD | WRITE_DATA | APPEND_DATA | GENERIC_WRITE,
            Self::Link => WRITE_DATA | APPEND_DATA | WRITE_ATTRIBUTES | GENERIC_WRITE,
            Self::File | Self::Task => WRITE_DATA | APPEND_DATA | GENERIC_WRITE,
        }
    }
}

/// `ACCESS_ALLOWED_CALLBACK_ACE_TYPE`: an allow ACE with a condition, which is
/// not evaluated here and so counts as granted.
pub(crate) const ACE_ALLOWED_CALLBACK: u8 = 9;
/// The ACE types that only take rights away: plain, object, callback and
/// callback-object deny.
const DENY_KINDS: [u8; 4] = [super::ACE_DENIED, 6, 10, 12];
/// `INHERIT_ONLY_ACE`: for what is created inside, not for the object itself.
const INHERIT_ONLY: u8 = 0x8;

const SYSTEM: &str = "S-1-5-18";
const ADMINISTRATORS: &str = "S-1-5-32-544";
const TRUSTED_INSTALLER: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
/// CREATOR OWNER, which no token holds, and OWNER RIGHTS, which is whoever the
/// owner is; the owner is judged on its own.
const OWNER_STAND_INS: [&str; 2] = ["S-1-3-0", "S-1-3-4"];

/// Whether `sid` is the user `ours`, SYSTEM, Administrators or
/// TrustedInstaller.
pub(crate) fn is_trusted(sid: &str, ours: &str) -> bool {
    !sid.is_empty()
        && [ours, SYSTEM, ADMINISTRATORS, TRUSTED_INSTALLER]
            .iter()
            .any(|trusted| sid.eq_ignore_ascii_case(trusted))
}

/// Whether `sid` is the Administrators group.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn is_administrators(sid: &str) -> bool {
    sid.eq_ignore_ascii_case(ADMINISTRATORS)
}

impl AclEntry {
    /// The rights to leave this entry when its account is to change nothing
    /// any more, or `None` when it may keep what it has: the account is
    /// trusted, or the entry grants nothing.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn without_rights_to_change(&self, ours: &str) -> Option<u32> {
        let grants = matches!(self.kind, super::ACE_ALLOWED | ACE_ALLOWED_CALLBACK);
        if !grants || is_trusted(&self.sid, ours) || OWNER_STAND_INS.contains(&self.sid.as_str()) {
            return None;
        }
        let mut mask = self.mask;
        if mask & GENERIC_ALL != 0 {
            mask |= GENERIC_READ | GENERIC_EXECUTE;
        }
        Some(mask & !(Role::Holder.dangerous() | WRITE_ATTRIBUTES | WRITE_EXTENDED_ATTRIBUTES))
    }
}

/// Why an object is not only the user's to change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Foreign {
    /// This account owns it, and an owner can always change its permissions.
    Owner(String),
    /// This account or group may change it.
    Writer(String),
    /// It has no DACL, so everyone may change it.
    NoDacl,
    /// Its DACL holds an ACE of a type not understood here.
    UnknownAce(u8),
}

/// Who besides the user `ours` could change an object of `role`, or `None`.
/// A deny ACE is not credited against an allow: that can refuse an object the
/// deny would have saved, never accept one it would not.
pub(crate) fn foreign_writer(security: &Security, role: Role, ours: &str) -> Option<Foreign> {
    foreign_writer_except(security, role, ours, |_| false)
}

/// [`foreign_writer`] without the entries `harmless` says give nobody access.
/// It is asked only about one that would be the answer.
pub(crate) fn foreign_writer_except(
    security: &Security,
    role: Role,
    ours: &str,
    harmless: impl Fn(&AclEntry) -> bool,
) -> Option<Foreign> {
    if !is_trusted(&security.owner, ours) {
        return Some(Foreign::Owner(security.owner.clone()));
    }
    let Some(dacl) = &security.dacl else {
        return Some(Foreign::NoDacl);
    };
    dacl.iter()
        .filter(|ace| ace.flags & INHERIT_ONLY == 0)
        .find_map(|ace| match ace.kind {
            super::ACE_ALLOWED | ACE_ALLOWED_CALLBACK => (ace.mask & role.dangerous() != 0
                && !is_trusted(&ace.sid, ours)
                && !OWNER_STAND_INS.contains(&ace.sid.as_str())
                && !harmless(ace))
            .then(|| Foreign::Writer(ace.sid.clone())),
            kind if DENY_KINDS.contains(&kind) => None,
            kind => Some(Foreign::UnknownAce(kind)),
        })
}

impl Foreign {
    /// The sentence about `what` ("`C:\x`", "the task"), with each SID put
    /// through `name`.
    pub(crate) fn describe(&self, what: &str, name: impl Fn(&str) -> String) -> String {
        match self {
            Self::Owner(sid) => format!("{what} belongs to {}", name(sid)),
            Self::Writer(sid) => format!("{what} can be changed by {}", name(sid)),
            Self::NoDacl => format!("{what} has no permissions set, so everyone can change it"),
            Self::UnknownAce(kind) => {
                format!("{what} has a permission entry of a kind not understood here ({kind})")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "S-1-5-21-1-2-3-1001";
    const OTHER: &str = "S-1-5-21-1-2-3-1002";
    const USERS: &str = "S-1-5-32-545";
    const AUTHENTICATED: &str = "S-1-5-11";
    const FULL: u32 = 0x1F_01FF;
    const MODIFY: u32 = 0x13_01BF;
    const READ: u32 = 0x12_00A9;

    const ALL_ROLES: [Role; 5] = [
        Role::Ancestor,
        Role::Holder,
        Role::Link,
        Role::File,
        Role::Task,
    ];

    fn allow(sid: &str, mask: u32) -> AclEntry {
        AclEntry {
            kind: super::super::ACE_ALLOWED,
            flags: 0,
            mask,
            sid: sid.into(),
        }
    }

    fn mine(extra: &[AclEntry]) -> Security {
        let mut dacl = vec![
            allow(SYSTEM, FULL),
            allow(ADMINISTRATORS, FULL),
            allow(ME, FULL),
        ];
        dacl.extend_from_slice(extra);
        Security {
            owner: ME.into(),
            dacl: Some(dacl),
        }
    }

    #[test]
    fn what_only_the_user_and_the_system_can_change_is_accepted() {
        for role in ALL_ROLES {
            for owner in [ME, SYSTEM, ADMINISTRATORS, TRUSTED_INSTALLER] {
                let mut security = mine(&[allow(USERS, READ)]);
                security.owner = owner.into();
                assert_eq!(
                    foreign_writer(&security, role, ME),
                    None,
                    "{role:?} {owner}"
                );
            }
        }
    }

    #[test]
    fn another_owner_is_refused_whatever_the_dacl_says() {
        let mut security = mine(&[]);
        for owner in [OTHER, USERS, ""] {
            security.owner = owner.into();
            for role in ALL_ROLES {
                assert_eq!(
                    foreign_writer(&security, role, ME),
                    Some(Foreign::Owner(owner.into()))
                );
            }
        }
    }

    #[test]
    fn another_accounts_right_to_change_it_is_refused() {
        for role in ALL_ROLES {
            for mask in [FULL, MODIFY, DELETE, WRITE_DAC, WRITE_OWNER, GENERIC_ALL] {
                assert_eq!(
                    foreign_writer(&mine(&[allow(OTHER, mask)]), role, ME),
                    Some(Foreign::Writer(OTHER.into())),
                    "{role:?} {mask:#x}"
                );
            }
        }
        let mut conditional = allow(OTHER, FULL);
        conditional.kind = ACE_ALLOWED_CALLBACK;
        assert!(foreign_writer(&mine(&[conditional]), Role::File, ME).is_some());
    }

    /// `C:\`: every user may create folders, and what is created inherits
    /// their Modify right. `C:\ProgramData`: every user may add files too.
    /// Neither is a way to replace what is already further down.
    #[test]
    fn the_usual_top_level_folders_are_accepted_on_the_way_but_not_as_the_holder() {
        let mut inherited = allow(AUTHENTICATED, MODIFY);
        inherited.flags = INHERIT_ONLY | 0x3;
        let drive = mine(&[inherited, allow(AUTHENTICATED, APPEND_DATA)]);
        let program_data = mine(&[allow(
            USERS,
            WRITE_DATA | APPEND_DATA | 0x10 | WRITE_ATTRIBUTES,
        )]);
        for (security, sid) in [(&drive, AUTHENTICATED), (&program_data, USERS)] {
            assert_eq!(foreign_writer(security, Role::Ancestor, ME), None);
            assert_eq!(
                foreign_writer(security, Role::Holder, ME),
                Some(Foreign::Writer(sid.into())),
                "a DLL or helper added beside the program would run"
            );
        }
        assert!(
            foreign_writer(&program_data, Role::Link, ME).is_some(),
            "a junction anyone may write the attributes of can be pointed elsewhere"
        );
    }

    #[test]
    fn a_missing_dacl_and_an_unknown_entry_are_refused_and_a_deny_is_not() {
        let mut security = mine(&[]);
        security.dacl = None;
        assert_eq!(
            foreign_writer(&security, Role::Task, ME),
            Some(Foreign::NoDacl)
        );
        let of_kind = |kind| {
            let mut ace = allow(OTHER, FULL);
            ace.kind = kind;
            foreign_writer(&mine(&[ace]), Role::File, ME)
        };
        assert_eq!(of_kind(5), Some(Foreign::UnknownAce(5)));
        for deny in DENY_KINDS {
            assert_eq!(of_kind(deny), None);
        }
    }

    /// What is left of each entry once its account is to change nothing is
    /// accepted for every kind of object, and still lets it read.
    #[test]
    fn rights_to_change_are_taken_and_the_others_stay() {
        let left = |sid: &str, mask| allow(sid, mask).without_rights_to_change(ME);
        assert_eq!(left(OTHER, FULL), Some(READ));
        assert_eq!(left(USERS, MODIFY), Some(READ));
        assert_eq!(left(USERS, READ), Some(READ));
        assert_eq!(
            left(USERS, GENERIC_ALL),
            Some(GENERIC_READ | GENERIC_EXECUTE)
        );
        for role in ALL_ROLES {
            for mask in [FULL, MODIFY, GENERIC_ALL, GENERIC_WRITE, DELETE] {
                let entry = allow(OTHER, left(OTHER, mask).unwrap());
                assert_eq!(foreign_writer(&mine(&[entry]), role, ME), None);
            }
        }
        for sid in [ME, SYSTEM, ADMINISTRATORS, OWNER_STAND_INS[0]] {
            assert_eq!(left(sid, FULL), None, "{sid}");
        }
        let mut deny = allow(OTHER, FULL);
        deny.kind = super::super::ACE_DENIED;
        assert_eq!(deny.without_rights_to_change(ME), None);
    }

    #[test]
    fn the_owner_stand_ins_add_nobody() {
        for sid in OWNER_STAND_INS {
            assert_eq!(
                foreign_writer(&mine(&[allow(sid, FULL)]), Role::File, ME),
                None
            );
        }
    }
}
