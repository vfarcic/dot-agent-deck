//! Issue #3108: the permission entry Codex's own sandbox leaves on a folder.
//!
//! To let a sandboxed command write to a folder, Codex on Windows makes up an
//! identifier, `S-1-5-21-` and four random numbers, grants it Modify there and
//! starts the command with a token *restricted* to it (`cap.rs` and `token.rs`
//! of its `windows-sandbox-rs`). A restricting identifier only takes access
//! away: Windows asks for the same right once more from the account itself. So
//! whoever puts it on a token gains nothing, and no account has it. The entry
//! stays on the folder after Codex ends.
//!
//! In a DACL the entry looks like another person's account. Codex writes which
//! identifier belongs to which folder into `cap_sid` in its home, and only an
//! entry recorded there for the very folder, or for one above it, is taken for
//! the sandbox's. `windows.rs` adds what needs the system: the file is one only
//! this user can write, and Windows finds no account of that identifier on a
//! computer in no domain. In a domain the exception does not apply: Windows gives
//! the same answer when the domain does not reply in time, so an account of it
//! could pass for nobody.
//!
//! Codex's *elevated* sandbox also grants the local group `CodexSandboxUsers`,
//! whose members are accounts of the computer that every user's Codex shares.
//! That is another account that can change the folder, and stays one here.

use std::collections::HashMap;

use super::foreign_writer::AclEntry;

/// The file in Codex's home that records the identifiers.
pub(crate) const FILE_NAME: &str = "cap_sid";

/// Modify, and deleting what is in the folder, which older versions of Codex
/// granted too. The right to change the permissions or the owner is not in it.
const MOST_CODEX_GRANTS: u32 = 0x13_01FF;

#[derive(serde::Deserialize)]
struct Recorded {
    #[serde(default)]
    workspace_by_cwd: HashMap<String, String>,
    #[serde(default)]
    writable_root_by_path: HashMap<String, String>,
}

/// The identifiers Codex recorded, each with the folder it is for.
pub(crate) struct SandboxIds(Vec<(String, String)>);

impl SandboxIds {
    /// What the text of a `cap_sid` file records for single folders. `None` for
    /// a text that is not one; the form of Codex before 2026, one identifier
    /// for every folder, records none.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let recorded: Recorded = serde_json::from_str(text.trim()).ok()?;
        let all = recorded
            .workspace_by_cwd
            .into_iter()
            .chain(recorded.writable_root_by_path);
        Some(Self(
            all.map(|(folder, sid)| (folder_key(&folder), sid))
                .collect(),
        ))
    }

    /// Whether `entry` on `object`, a path without links, is one Codex's
    /// sandbox made for it or for a folder above it, which hands it down.
    /// `ours` is the user's SID.
    pub(crate) fn made(&self, entry: &AclEntry, object: &str, ours: &str) -> bool {
        let object = folder_key(object);
        entry.kind == super::ACE_ALLOWED
            && entry.mask & !MOST_CODEX_GRANTS == 0
            && is_made_up(&entry.sid, ours)
            && self.0.iter().any(|(folder, sid)| {
                *sid == entry.sid
                    && object
                        .strip_prefix(folder.as_str())
                        .is_some_and(|below| below.is_empty() || below.starts_with('/'))
            })
    }
}

/// Whether `sid` has the form of an identifier Codex makes up and is not one
/// of the computer or domain the user `ours` belongs to.
fn is_made_up(sid: &str, ours: &str) -> bool {
    let Some(numbers) = sid.strip_prefix("S-1-5-21-") else {
        return false;
    };
    let authority = |sid: &str| sid.rsplit_once('-').map(|(before, _)| before.to_string());
    numbers.split('-').count() == 4
        && numbers
            .split('-')
            .all(|number| number.parse::<u32>().is_ok())
        && authority(sid) != authority(ours)
}

/// `path` as Codex writes a folder in `cap_sid`, without a `/` at the end.
fn folder_key(path: &str) -> String {
    path.replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::super::ACE_DENIED;
    use super::super::foreign_writer::{ACE_ALLOWED_CALLBACK, Foreign, Role, Security};
    use super::super::foreign_writer::{foreign_writer, foreign_writer_except};
    use super::*;

    const ME: &str = "S-1-5-21-3623141043-222354088-1664389985-1001";
    const OTHER: &str = "S-1-5-21-3623141043-222354088-1664389985-1002";
    const FOR_PROJ: &str = "S-1-5-21-2391346014-4142345832-1157225024-1054383913";
    const FOR_TEMP: &str = "S-1-5-21-916781669-1312933041-1884267885-1395259068";
    const FOR_ALL: &str = "S-1-5-21-1183501413-797516345-1888723287-1425008945";
    /// What Codex 0.179.0 grants.
    const MODIFY: u32 = 0x13_01BF;

    /// A file Codex 0.179.0 wrote on Windows Server 2025.
    fn recorded() -> SandboxIds {
        SandboxIds::parse(&format!(
            r#"{{"workspace":"{FOR_ALL}","readonly":"S-1-5-21-3113856800-3968094158-3860152987-1805842592","workspace_by_cwd":{{"c:/users/deck/proj":"{FOR_PROJ}"}},"writable_root_by_path":{{"c:/users/deck/appdata/local/temp":"{FOR_TEMP}"}}}}"#
        ))
        .unwrap()
    }

    fn entry(sid: &str) -> AclEntry {
        AclEntry {
            kind: super::super::ACE_ALLOWED,
            flags: 0,
            mask: MODIFY,
            sid: sid.into(),
        }
    }

    #[test]
    fn the_entry_codex_recorded_for_the_folder_is_its_sandboxs() {
        let ids = recorded();
        for object in [
            r"C:\Users\deck\proj",
            r"c:\users\DECK\proj\",
            r"C:\Users\deck\proj\src\deep",
        ] {
            assert!(ids.made(&entry(FOR_PROJ), object, ME), "{object}");
        }
        assert!(ids.made(&entry(FOR_TEMP), r"C:\Users\deck\AppData\Local\Temp\x", ME));
        let mut older = entry(FOR_PROJ);
        older.mask |= 0x40;
        assert!(ids.made(&older, r"C:\Users\deck\proj", ME));
    }

    #[test]
    fn an_entry_recorded_for_another_folder_is_not() {
        let ids = recorded();
        for object in [
            r"C:\Users\deck",
            r"C:\Users\deck\proj2",
            r"C:\Users\deck\other",
            r"D:\Users\deck\proj",
        ] {
            assert!(!ids.made(&entry(FOR_PROJ), object, ME), "{object}");
        }
        let proj = r"C:\Users\deck\proj";
        assert!(!ids.made(&entry(FOR_TEMP), proj, ME));
        assert!(!ids.made(&entry(FOR_ALL), proj, ME), "for no one folder");
    }

    /// Whatever the file says, an account of this computer or its domain, a
    /// well-known group and an entry Codex would not make are never accepted.
    #[test]
    fn a_record_does_not_make_an_account_the_sandboxs() {
        let proj = r"C:\Users\deck\proj";
        for sid in [
            OTHER,
            "S-1-5-11",
            "S-1-1-0",
            "S-1-5-32-545",
            "S-1-5-21-1-2-3",
            "S-1-5-21-1-2-3-4-5",
            "S-1-5-21-1-2-3-x",
            "",
        ] {
            let ids = SandboxIds::parse(&format!(
                r#"{{"workspace_by_cwd":{{"c:/users/deck/proj":"{sid}"}}}}"#
            ))
            .unwrap();
            assert!(!ids.made(&entry(sid), proj, ME), "{sid}");
        }
        let ids = recorded();
        for mask in [0x4_0000, 0x8_0000, 0x1000_0000, 0x4000_0000] {
            let mut wider = entry(FOR_PROJ);
            wider.mask |= mask;
            assert!(!ids.made(&wider, proj, ME), "{mask:#x}");
        }
        for kind in [ACE_ALLOWED_CALLBACK, ACE_DENIED, 5] {
            let mut other = entry(FOR_PROJ);
            other.kind = kind;
            assert!(!ids.made(&other, proj, ME), "{kind}");
        }
    }

    #[test]
    fn a_text_that_records_no_folder_accepts_nothing() {
        for text in ["", FOR_PROJ, "{", r#"{"workspace_by_cwd":[]}"#] {
            assert!(SandboxIds::parse(text).is_none(), "{text}");
        }
        let none = SandboxIds::parse(&format!(r#"{{"workspace":"{FOR_PROJ}"}}"#)).unwrap();
        assert!(!none.made(&entry(FOR_PROJ), r"C:\Users\deck\proj", ME));
        let root = SandboxIds::parse(&format!(r#"{{"workspace_by_cwd":{{"":"{FOR_PROJ}"}}}}"#));
        assert!(
            !root
                .unwrap()
                .made(&entry(FOR_PROJ), r"C:\Users\deck\proj", ME)
        );
    }

    /// Leaving the sandbox's entry out hides no other one beside it.
    #[test]
    fn another_accounts_entry_beside_the_sandboxs_is_still_found() {
        let ids = recorded();
        let judge = |extra: &[AclEntry]| {
            let mut dacl = vec![entry(FOR_PROJ)];
            dacl.extend_from_slice(extra);
            let security = Security {
                owner: ME.into(),
                dacl: Some(dacl),
            };
            let made = |ace: &AclEntry| ids.made(ace, r"C:\Users\deck\proj", ME);
            assert!(foreign_writer(&security, Role::Holder, ME).is_some());
            foreign_writer_except(&security, Role::Holder, ME, made)
        };
        assert_eq!(judge(&[]), None);
        assert_eq!(judge(&[entry(OTHER)]), Some(Foreign::Writer(OTHER.into())));
        assert_eq!(
            judge(&[entry("S-1-5-11")]),
            Some(Foreign::Writer("S-1-5-11".into()))
        );
    }
}
