//! Issue #824: write a project orchestration's role `command` (and `agent`)
//! values into its `.dot-agent-deck.toml`, keeping every comment, blank line
//! and key order of the hand-written file.
//!
//! This is the daemon side of
//! [`crate::daemon_protocol::AttachRequest::SetProjectRoleCommands`]. The
//! daemon's project verbs otherwise only read that file
//! ([`crate::project_resolve`]).
//!
//! # What it writes, and what it refuses
//!
//! * **Only the `command` and `agent` values of roles the named
//!   orchestration's own `[[orchestrations]]` block lists.** The file is edited
//!   with [`toml_edit::DocumentMut`]: each targeted value is replaced and keeps
//!   the old value's decor (the same-line trailing comment), and every other
//!   byte of the file is re-emitted as it was. A role entry with no `command`
//!   key (a patch entry in a block that `extends` another) gets one added.
//! * **Role ORDER is never written.** In a block that `extends` another the
//!   order is the parent's and cannot be changed there, and moving
//!   array-of-tables entries would have to carry each entry's leading comments
//!   by hand.
//! * **A role the block does not list** — one inherited only through
//!   `extends` — is refused with
//!   [`crate::daemon_protocol::PROJECT_ERR_ROLE_NOT_IN_BLOCK`] rather than
//!   given a new `[[orchestrations.roles]]` table, because a table appended in
//!   the wrong place silently belongs to the next orchestration.
//! * **Only text the user approved can be edited** (PRD #1885): the write is
//!   refused with [`crate::daemon_protocol::PROJECT_ERR_NOT_APPROVED`] unless
//!   the orchestration's current text is the approved text. A write changes
//!   that text, so afterwards the orchestration reads `changed` until the
//!   client approves the new text with the existing `ApproveProjectTrust`.
//! * **A symlinked `.dot-agent-deck.toml` is refused, never written through**
//!   ([`crate::daemon_protocol::PROJECT_ERR_CONFIG_WRITE_FAILED`]), the same
//!   stance [`crate::project_resolve::read_config_file`] takes on reading one.
//!
//! On every refusal the file's bytes are unchanged.
//!
//! # Concurrency
//!
//! The client names the [`crate::project_resolve::config_revision`] it read;
//! the write is refused with
//! [`crate::daemon_protocol::PROJECT_ERR_STALE_REVISION`] when the file's
//! bytes no longer hash to it, checked when the file is read. After the
//! replacement is written and synced, immediately before the rename
//! ([`crate::config::write_config_strictly`]), the file is read again and must
//! still have the same bytes and be the same file, with the same mode, owner,
//! group and number of links, in the same folder (issue #824 audit A2);
//! otherwise the write is refused the same way. Two writes through this
//! function in one process are serialised. A change saved between that last
//! check and the rename is not caught: editors take no lock.
//!
//! A config that carries an access control list, or whose folder gives new
//! files one, is refused with
//! [`crate::daemon_protocol::PROJECT_ERR_CONFIG_WRITE_FAILED`] (issue #824
//! audit A1): the replacement would keep the file's mode but not its ACL.

use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::daemon_protocol::{
    PROJECT_ERR_AMBIGUOUS_ORCHESTRATION, PROJECT_ERR_CONFIG_WRITE_FAILED,
    PROJECT_ERR_INVALID_ROLE_COMMANDS, PROJECT_ERR_NOT_APPROVED, PROJECT_ERR_ROLE_NOT_IN_BLOCK,
    PROJECT_ERR_STALE_REVISION, PROJECT_ERR_UNRESOLVED,
};
use crate::project_config::{CONFIG_FILE_NAME, ProjectConfig};
use crate::project_resolve::ProjectResolveError;
use crate::project_trust::{TrustCheck, TrustStore};

/// The most bytes one role's `command` may hold: 64 KiB, the desktop's own
/// bound on a profile command.
pub const MAX_ROLE_COMMAND_BYTES: usize = 64 * 1024;

/// The most bytes a role name or an `agent` value may hold.
pub const MAX_ROLE_FIELD_BYTES: usize = 256;

/// The most roles one request may edit.
pub const MAX_ROLE_EDITS: usize = 64;

/// The most bytes an `expected_revision` may hold. A real one is 42
/// (`fnv1a128-` and 32 hex digits).
const MAX_REVISION_BYTES: usize = 128;

/// One role's new values, as a client sends them on
/// [`crate::daemon_protocol::AttachRequest::SetProjectRoleCommands`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleCommandEdit {
    /// The role's `name`, as the orchestration's block writes it.
    pub name: String,
    /// The new `command`.
    pub command: String,
    /// The new `agent`; `None` leaves the role's `agent` as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

/// Why [`set_role_commands`] wrote nothing.
#[derive(Debug)]
pub enum WriteError {
    /// The request itself is not one that can be written (a bound, a control
    /// character, a duplicate, an unknown role, a layout this does not edit).
    Invalid(String),
    /// The directory holds no `.dot-agent-deck.toml`.
    NoConfig,
    /// The config could not be read or does not parse.
    Unreadable,
    /// No orchestration of that name.
    NoOrchestration,
    /// More than one orchestration of that name.
    AmbiguousOrchestration,
    /// The config is no longer the bytes the client read.
    StaleRevision,
    /// The orchestration's current text is not the approved text.
    NotApproved,
    /// The role has no entry in the orchestration's own block.
    RoleNotInBlock(String),
    /// The file could not be replaced (a read-only file or folder, a full
    /// disk, a symlinked config, …). The reason names no file content.
    WriteFailed(String),
    /// The approval store or the project identity could not be read.
    Store(std::io::Error),
}

impl WriteError {
    /// The sentence a client is answered with, starting with its code. It
    /// never quotes the config's content.
    pub fn refusal(&self) -> String {
        match self {
            WriteError::Invalid(reason) => format!("{PROJECT_ERR_INVALID_ROLE_COMMANDS}: {reason}"),
            WriteError::NoConfig => {
                format!("{PROJECT_ERR_UNRESOLVED}: that directory holds no project config")
            }
            WriteError::Unreadable => {
                format!("{PROJECT_ERR_UNRESOLVED}: that project's config could not be read")
            }
            WriteError::NoOrchestration => crate::project_resolve::no_such_orchestration_refusal(),
            WriteError::AmbiguousOrchestration => format!(
                "{PROJECT_ERR_AMBIGUOUS_ORCHESTRATION}: that project declares more than one \
                 orchestration under that name, so which one to edit is not clear; give them \
                 distinct names"
            ),
            WriteError::StaleRevision => format!(
                "{PROJECT_ERR_STALE_REVISION}: the project config changed since it was read, so \
                 nothing was written; read it again and redo the change"
            ),
            WriteError::NotApproved => format!(
                "{PROJECT_ERR_NOT_APPROVED}: that orchestration's commands and prompts are not \
                 approved as its config now reads, so nothing was written; review and approve \
                 them first"
            ),
            WriteError::RoleNotInBlock(role) => format!(
                "{PROJECT_ERR_ROLE_NOT_IN_BLOCK}: {role} has no entry in that orchestration's \
                 own block (it is inherited); edit it where it is defined, or add an entry by hand"
            ),
            WriteError::WriteFailed(reason) => format!(
                "{PROJECT_ERR_CONFIG_WRITE_FAILED}: the project config could not be written: \
                 {reason}"
            ),
            WriteError::Store(_) => {
                format!("{PROJECT_ERR_UNRESOLVED}: the approval store could not be read or written")
            }
        }
    }
}

/// The request-shape checks, made before any file is touched: the revision,
/// the number of roles, and each role's name, command and agent. Duplicate
/// role names are refused, since which value should win is not clear.
pub fn validate_edits(
    expected_revision: &str,
    edits: &[RoleCommandEdit],
) -> Result<(), WriteError> {
    if expected_revision.is_empty()
        || expected_revision.len() > MAX_REVISION_BYTES
        || expected_revision.chars().any(char::is_control)
    {
        return Err(WriteError::Invalid(
            "expected_revision must be the config_revision the client read".to_string(),
        ));
    }
    if edits.is_empty() {
        return Err(WriteError::Invalid("no roles to write".to_string()));
    }
    if edits.len() > MAX_ROLE_EDITS {
        return Err(WriteError::Invalid(format!(
            "at most {MAX_ROLE_EDITS} roles can be written at once"
        )));
    }
    let mut seen = std::collections::BTreeSet::new();
    for edit in edits {
        if edit.name.trim().is_empty()
            || edit.name.len() > MAX_ROLE_FIELD_BYTES
            || edit.name.chars().any(char::is_control)
        {
            return Err(WriteError::Invalid(format!(
                "a role name must be non-empty, at most {MAX_ROLE_FIELD_BYTES} bytes and free of \
                 control characters"
            )));
        }
        if !seen.insert(edit.name.as_str()) {
            return Err(WriteError::Invalid(format!(
                "role {} is named more than once",
                edit.name
            )));
        }
        if edit.command.trim().is_empty() {
            return Err(WriteError::Invalid(format!(
                "role {}'s command is empty",
                edit.name
            )));
        }
        if edit.command.len() > MAX_ROLE_COMMAND_BYTES {
            return Err(WriteError::Invalid(format!(
                "role {}'s command must be at most {MAX_ROLE_COMMAND_BYTES} bytes",
                edit.name
            )));
        }
        if edit.command.chars().any(|c| c.is_control() && c != '\t') {
            return Err(WriteError::Invalid(format!(
                "role {}'s command must contain no NUL, line break or other control character \
                 but a tab",
                edit.name
            )));
        }
        if let Some(agent) = &edit.agent
            && (agent.trim().is_empty()
                || agent.len() > MAX_ROLE_FIELD_BYTES
                || agent.chars().any(char::is_control))
        {
            return Err(WriteError::Invalid(format!(
                "role {}'s agent must be non-empty, at most {MAX_ROLE_FIELD_BYTES} bytes and \
                 free of control characters",
                edit.name
            )));
        }
    }
    Ok(())
}

/// Serialises this process's writes, so two clients' writes cannot both pass
/// the revision check and then replace each other.
static WRITES: Mutex<()> = Mutex::new(());

/// Write `edits` into orchestration `orchestration` of the config in the
/// canonical project directory `dir`, provided the file still hashes to
/// `expected_revision` and that orchestration's current text is approved in
/// `store`. Answers the [`crate::project_resolve::config_revision`] of the
/// bytes now in the file. An edit that changes no byte writes nothing.
///
/// `orchestration` is matched as [`crate::project_trust::inspect_config`]
/// matches it — the name the approval is kept under, then the name the config
/// was loaded under — so it is the orchestration a `ProjectTrustState` for the
/// same name showed.
pub fn set_role_commands(
    store: &TrustStore,
    dir: &Path,
    orchestration: &str,
    expected_revision: &str,
    edits: &[RoleCommandEdit],
) -> Result<String, WriteError> {
    validate_edits(expected_revision, edits)?;
    let _serial = WRITES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let path = dir.join(CONFIG_FILE_NAME);
    // Which folder holds the file, and which file was read with its mode,
    // owner, group and links, taken from the handle the bytes were read
    // through: the last check before the rename compares all of it again.
    let folder = crate::config::FileIdentity::of_folder(&path);
    let (text, stamp) =
        crate::project_resolve::read_config_file_stamped(&path).map_err(|e| match e {
            ProjectResolveError::NoConfig => WriteError::NoConfig,
            ProjectResolveError::ConfigIsSymlink => symlink_refusal(),
            _ => WriteError::Unreadable,
        })?;
    if crate::project_resolve::config_revision(&text) != expected_revision {
        return Err(WriteError::StaleRevision);
    }
    let config = crate::project_resolve::parse_project_config(dir, &text)
        .map_err(|_| WriteError::Unreadable)?;

    let project = crate::project_trust::project_identity(dir).map_err(WriteError::Store)?;
    let index = orchestration_index(&project, dir, &config, orchestration)?;
    let resolved = &config.orchestrations[index];
    let approvals = store.load().map_err(WriteError::Store)?;
    if !TrustCheck::evaluate(&approvals, project, dir, resolved)
        .verdict
        .is_approved()
    {
        return Err(WriteError::NotApproved);
    }
    for edit in edits {
        if !resolved.roles.iter().any(|r| r.name == edit.name) {
            return Err(WriteError::Invalid(format!(
                "{} is not a role of that orchestration",
                edit.name
            )));
        }
    }

    let edited = edit_document(&text, index, edits)?;
    if edited == text {
        return Ok(crate::project_resolve::config_revision(&text));
    }
    check_edited(dir, &edited, &config, index, edits)?;

    let stale = std::cell::Cell::new(false);
    crate::config::write_config_strictly(&path, &path, edited.as_bytes(), Some(stamp), || {
        if still_as_read(&path, &text, stamp, folder) {
            Ok(())
        } else {
            stale.set(true);
            Err("it changed since it was read".to_string())
        }
    })
    .map_err(|reason| {
        if stale.get() || reason == crate::config::CONFIG_CHANGED_SINCE_READ {
            WriteError::StaleRevision
        } else {
            WriteError::WriteFailed(reason)
        }
    })?;
    Ok(crate::project_resolve::config_revision(&edited))
}

/// Whether the config at `path` is still exactly what the write read — the
/// same bytes, the same file (device and inode) with the same mode, owner,
/// group and number of links, in the same folder — checked by the strict save
/// after the replacement is written and synced, just before the rename
/// (issue #824 audit A2). A change visible when this runs refuses the write
/// rather than being overwritten or undone: a hand edit, a `chmod`, a file
/// swapped for one with the same bytes, a new hard link. A change made after
/// it, before the rename, is not caught.
fn still_as_read(
    path: &Path,
    text: &str,
    stamp: crate::config::FileStamp,
    folder: Option<crate::config::FileIdentity>,
) -> bool {
    crate::config::FileIdentity::of_folder(path) == folder
        && matches!(
            crate::project_resolve::read_config_file_stamped(path),
            Ok((now, now_stamp)) if now == text && now_stamp == stamp
        )
}

fn symlink_refusal() -> WriteError {
    WriteError::WriteFailed(format!(
        "{CONFIG_FILE_NAME} is a symbolic link, which is not written through; edit the file it \
         points at by hand"
    ))
}

/// The index of `orchestration` among `config`'s blocks, which is its index
/// among the file's `[[orchestrations]]` tables too: the loader resolves the
/// blocks in file order, one for one.
fn orchestration_index(
    project: &Path,
    dir: &Path,
    config: &ProjectConfig,
    orchestration: &str,
) -> Result<usize, WriteError> {
    let by_approval: Vec<usize> = config
        .orchestrations
        .iter()
        .enumerate()
        .filter(|(_, o)| {
            crate::project_trust::approval_name(project, dir, &o.name) == orchestration
        })
        .map(|(i, _)| i)
        .collect();
    let matches = if by_approval.is_empty() {
        config
            .orchestrations
            .iter()
            .enumerate()
            .filter(|(_, o)| o.name == orchestration)
            .map(|(i, _)| i)
            .collect()
    } else {
        by_approval
    };
    match matches.as_slice() {
        [] => Err(WriteError::NoOrchestration),
        [one] => Ok(*one),
        _ => Err(WriteError::AmbiguousOrchestration),
    }
}

fn hand_edit(what: &str) -> WriteError {
    WriteError::Invalid(format!(
        "{what}, which this does not edit; edit the file by hand"
    ))
}

/// `text` with each edit's `command` (and `agent`, when sent) written into the
/// role entries of the `index`th `[[orchestrations]]` table.
fn edit_document(
    text: &str,
    index: usize,
    edits: &[RoleCommandEdit],
) -> Result<String, WriteError> {
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|_| WriteError::Unreadable)?;
    let blocks = match doc.get_mut("orchestrations") {
        Some(toml_edit::Item::ArrayOfTables(blocks)) => blocks,
        _ => {
            return Err(hand_edit(
                "the orchestrations are not written as [[orchestrations]] tables",
            ));
        }
    };
    let block = blocks.get_mut(index).ok_or_else(|| {
        hand_edit("the orchestrations are not written as [[orchestrations]] tables")
    })?;
    for edit in edits {
        let entries = match block.get_mut("roles") {
            None => return Err(WriteError::RoleNotInBlock(edit.name.clone())),
            Some(toml_edit::Item::ArrayOfTables(entries)) => entries,
            Some(_) => {
                return Err(hand_edit(
                    "that orchestration's roles are not written as [[orchestrations.roles]] tables",
                ));
            }
        };
        let mut matching = entries
            .iter_mut()
            .filter(|entry| entry.get("name").and_then(|n| n.as_str()) == Some(edit.name.as_str()));
        let Some(entry) = matching.next() else {
            return Err(WriteError::RoleNotInBlock(edit.name.clone()));
        };
        if matching.next().is_some() {
            return Err(hand_edit(&format!(
                "that orchestration's block lists {} more than once",
                edit.name
            )));
        }
        set_string(entry, "command", &edit.command)?;
        if let Some(agent) = &edit.agent {
            set_string(entry, "agent", agent)?;
        }
    }
    Ok(doc.to_string())
}

/// Set `key` of `table` to the string `new`: in place, keeping the old value's
/// decor (the space before it and a same-line comment after it), or as a new
/// key after the table's last one.
fn set_string(table: &mut toml_edit::Table, key: &str, new: &str) -> Result<(), WriteError> {
    match table.get_mut(key) {
        Some(item) => {
            let Some(value) = item.as_value_mut().filter(|v| v.is_str()) else {
                return Err(hand_edit(&format!("a role's {key} is not a plain string")));
            };
            if value.as_str() == Some(new) {
                return Ok(());
            }
            let decor = value.decor().clone();
            let mut replacement = toml_edit::Value::from(new);
            *replacement.decor_mut() = decor;
            *value = replacement;
        }
        None => {
            table.insert(key, toml_edit::value(new));
        }
    }
    Ok(())
}

/// The edited text still reads, with the same orchestrations, and the edited
/// orchestration's roles now resolve to exactly the values written.
fn check_edited(
    dir: &Path,
    edited: &str,
    before: &ProjectConfig,
    index: usize,
    edits: &[RoleCommandEdit],
) -> Result<(), WriteError> {
    if edited.len() as u64 > crate::project_resolve::MAX_PROJECT_CONFIG_BYTES {
        return Err(WriteError::Invalid(format!(
            "the edited config would exceed the {}-byte limit",
            crate::project_resolve::MAX_PROJECT_CONFIG_BYTES
        )));
    }
    let unreadable = || WriteError::Invalid("the edited config would no longer read".to_string());
    let after =
        crate::project_resolve::parse_project_config(dir, edited).map_err(|_| unreadable())?;
    if after.orchestrations.len() != before.orchestrations.len() {
        return Err(unreadable());
    }
    let orch = &after.orchestrations[index];
    if orch.name != before.orchestrations[index].name {
        return Err(unreadable());
    }
    for edit in edits {
        let written = orch
            .roles
            .iter()
            .find(|r| r.name == edit.name)
            .is_some_and(|r| {
                r.command == edit.command
                    && edit
                        .agent
                        .as_ref()
                        .is_none_or(|agent| r.agent.as_deref() == Some(agent.as_str()))
            });
        if !written {
            return Err(unreadable());
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "project_config_write_tests.rs"]
mod tests;
